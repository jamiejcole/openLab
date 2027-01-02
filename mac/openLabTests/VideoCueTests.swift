// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The Video cue in the app (CT-03, VID-03; QLab 5 manual pp. 209-212), each flow of #643 on the
/// real engine with a stage host on a virtual display: the operator's action on the window, then
/// what the list, the inspector and the footer show. The picture itself is read back from the
/// stage host where it is cheap (the frame number of the test card each test movie carries).
@MainActor
final class VideoCueTests: XCTestCase {
    var app: AppController!
    var engine: TestEngine!
    var doc: ModelID = "none"
    var folder: URL!
    var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    var store: WorkspaceStore { wc.store }

    // The Video test show (mac/TestShows/Video): stages and cues.
    static let stage: ModelID = "00000000-0000-0000-0000-0000000000f1"
    static let side: ModelID = "00000000-0000-0000-0000-0000000000f2"
    static let movie: ModelID = "00000000-0000-0000-0000-0000000000a1"
    static let still: ModelID = "00000000-0000-0000-0000-0000000000a2"
    static let timedStill: ModelID = "00000000-0000-0000-0000-0000000000a3"
    static let empty: ModelID = "00000000-0000-0000-0000-0000000000a4"
    static let long: ModelID = "00000000-0000-0000-0000-0000000000a5"
    static let noStage: ModelID = "00000000-0000-0000-0000-0000000000a6"
    static let longName = "A very long name for a projection clip used in the second act.mov"

    override func setUp() async throws {
        engine = try await TestEngine.start(displays: "V1:1920x1080,V2:1280x720")
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) })
        app = AppController(session: session, scheduler: ManualScheduler())
        app.keyWindow = { [unowned self] in app.windows[doc]?.window }
        app.isTextEditing = { false }
        app.beep = {}
        session.start()
        await assertEventually { session.appClient.state == .connected }
    }

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        engine?.stopInBackground()
    }

    /// Opens a fresh copy of the Video show with its media made: a 4 s H.264 movie, a PNG and a
    /// JPEG still, and a 2 s movie with a long name.
    func openVideoShow(_ show: String = "Video", edit: ((URL) throws -> Void)? = nil) async throws {
        folder = engine.folder.appendingPathComponent("video-\(UUID().uuidString)", isDirectory: true)
        let source = try XCTUnwrap(TestEngine.testShows).appendingPathComponent(show)
        try FileManager.default.copyItem(at: source, to: folder)
        let media = folder.appendingPathComponent("media", isDirectory: true)
        try writeTestMedia(media.appendingPathComponent("clip.mov"), seconds: 4)
        try writeTestMedia(media.appendingPathComponent("still.png"), seconds: 0)
        try writeTestMedia(media.appendingPathComponent("card.jpg"), seconds: 0)
        try writeTestMedia(media.appendingPathComponent(Self.longName), seconds: 2)
        try edit?(folder)
        guard
            case .success(let opened) = await app.session.open(
                path: folder.appendingPathComponent("\(show).openlab").path)
        else { return XCTFail("open") }
        doc = opened
        try await windowUp()
        // The engine's media probes finish as background work, waited for by an advance.
        let probed = await eventually {
            try? await self.play(0)
            let movie = show == "Video" ? Self.movie : Self.geometryMovie
            return self.store.model?.cue(movie) == nil || self.store.mediaDurations[movie]?.picture != nil
        }
        if !probed {
            XCTFail(
                "the movie was never probed: \(store.problems[Self.movie] ?? []) \(String(engine.logText.suffix(3000)))"
            )
        }
    }

    /// A new untitled workspace (one stage, as File > New makes it).
    func openNewWorkspace() async throws {
        await assertEventually("the stage host listed its display") {
            guard case .success(let ok) = await self.engine.request(.listDisplays),
                case .displays(let list, _)? = ok.data
            else { return false }
            return !list.isEmpty
        }
        guard case .success(let made) = await app.session.newWorkspace() else { return XCTFail("new") }
        doc = made
        try await windowUp()
    }

    private func windowUp() async throws {
        await assertEventually("the window shows the workspace") {
            self.app.windows[self.doc]?.store.model != nil && self.app.windows[self.doc]?.cueList.listID != nil
        }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1300, height: 860), display: false)
        wc.window?.layoutIfNeeded()
    }

    // MARK: Doing what the operator does

    func sync() async { _ = await store.client.send({ .request(id: $0, .listPatchMappings) }) }

    func play(_ seconds: Double) async throws {
        try await engine.advance(seconds: seconds)
        await sync()
    }

    func click(_ id: ModelID) { wc.cueList.selectAsUser([id]) }

    /// The masthead's GO button, then the engine's answer.
    func go() async throws {
        wc.masthead.goButton.performClick(nil)
        await sync()
        try await play(0)
    }

    func perform(_ command: TransportCommand, on cue: ModelID) async throws {
        await app.perform(command, on: wc, cues: [cue]).value
        await sync()
        try await play(0)
    }

    /// `condition` comes true while the engine's background work (probes, file checks) is let run,
    /// device time standing still.
    func soon(
        _ message: String = "never became true", line: UInt = #line, _ condition: @MainActor () async -> Bool
    ) async {
        let ok = await eventually {
            try? await self.play(0)
            return await condition()
        }
        XCTAssertTrue(ok, message, line: line)
    }

    // MARK: What the window shows

    /// The text drawn in `column` of `id`'s row.
    func cell(_ id: ModelID, _ column: String) -> String? { cueCell(id, column)?.label.stringValue }

    func cueCell(_ id: ModelID, _ column: String) -> CueCell? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        guard row >= 0, col >= 0 else { return nil }
        return ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell
    }

    /// The run state the row's status cell draws (its icon's label), nil when none.
    func status(_ id: ModelID) -> String? {
        guard let cell = cueCell(id, "status"), !cell.images[1].isHidden else { return nil }
        return cell.images[1].accessibilityLabel()
    }

    /// The broken mark's tooltip: the reasons, as the Warnings list reads them.
    func brokenTip(_ id: ModelID) -> String? {
        guard status(id) == loc("cue.state.broken") else { return nil }
        return cueCell(id, "status")?.images[1].toolTip
    }

    /// The Target column draws the missing-file mark for `id`.
    func missingMark(_ id: ModelID) -> Bool {
        cueCell(id, "target")?.chooseButton.accessibilityLabel() == loc("cuelist.target.fileMissing")
    }

    /// Seconds the Duration column shows for `id`.
    func duration(_ id: ModelID) -> Double? { cell(id, "duration").flatMap(CueTime.parse) }

    /// The row's Duration cell shows `seconds` of the cue's run, as an Audio cue's counts up (the
    /// engine's `progress` for the cue).
    func expectRowTime(_ id: ModelID, _ seconds: Double, _ what: String, line: UInt = #line) {
        XCTAssertEqual(duration(id) ?? -1, seconds, accuracy: 0.1, what, line: line)
        XCTAssertNotNil(store.progress[id], "\(what): progress", line: line)
    }

    /// The test card's frame number `stage` shows now (nil: no card, black).
    func shownFrame(_ stage: ModelID = VideoCueTests.stage) async -> UInt16? {
        guard
            case .success(let ok) = await store.client.send({
                .request(id: $0, .stageProbe(stage: stage, points: [[0.5, 0.5]]))
            }),
            case .stageProbe(let frame, _)? = ok.data
        else { return nil }
        return frame
    }

    // MARK: Flow 1: adding a Video cue

    /// The Video toolbar button, then its Cues menu item (Cmd-3, as QLab 5's): each adds a Video cue
    /// on the workspace's first stage, drawn with the Video drawing and an empty name (its default
    /// name is its file's); with no file it is broken with that reason, as an Audio cue with no file is.
    func testTheVideoToolbarButtonOrItsShortcutAddsAVideoCueBrokenWithNoFile() async throws {
        try await openNewWorkspace()
        let firstStage = try XCTUnwrap(store.model?.stages.first?.id, "a new workspace has a stage")
        let group = try XCTUnwrap(CueToolbarView.kinds.firstIndex { $0 == [.video, .text] }, "the Video button")
        XCTAssertEqual(group, 2, "after Audio, as QLab's toolbar")
        let before = wc.cueList.roots.count
        wc.cueToolbar.add(group: group, segment: 0)
        await soon("a cue was added and selected") {
            self.wc.cueList.roots.count == before + 1 && self.wc.cueList.selectedIDs().count == 1
        }
        let added = try XCTUnwrap(wc.cueList.selectedIDs().first)
        try await assertNewVideoCue(added, stage: firstStage)

        // Cues > Video (Cmd-3).
        let delegate = AppDelegate()
        delegate.appController = app
        let items = MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items)
        let entry = try XCTUnwrap(items.first { $0.keyEquivalent == "3" && $0.keyEquivalentModifierMask == [.command] })
        XCTAssertEqual(entry.representedObject as? String, "video")
        XCTAssertTrue(delegate.validateMenuItem(entry))
        delegate.newCue(entry)
        await soon("the menu added a second cue") { self.wc.cueList.roots.count == before + 2 }
        let second = try XCTUnwrap(wc.cueList.selectedIDs().first)
        XCTAssertNotEqual(second, added)
        try await assertNewVideoCue(second, stage: firstStage)
        wc.setShowMode(true)
        XCTAssertFalse(delegate.validateMenuItem(entry), "no new cues in Show Mode")
    }

    private func assertNewVideoCue(_ id: ModelID, stage: ModelID, line: UInt = #line) async throws {
        await soon("broken with no file", line: line) {
            self.brokenTip(id)?.contains(loc("problem.no_media")) == true
        }
        let cue = try XCTUnwrap(store.model?.cue(id), line: line)
        XCTAssertEqual(cue.kindType, "video", line: line)
        XCTAssertEqual(cue.raw["kind"]?["stage"]?.stringValue, stage.raw, line: line)
        let type = try XCTUnwrap(cueCell(id, "status"), line: line).images[4]
        XCTAssertEqual(Icon.drawing(shownBy: type.image), .kindVideo, line: line)
        XCTAssertEqual(type.accessibilityLabel(), loc("cue.type.video"), line: line)
        XCTAssertEqual(
            cell(id, "name"), "", "an unnamed cue with no file has an empty Name cell", line: line)
        XCTAssertEqual(cell(id, "duration"), "", line: line)
        XCTAssertFalse(brokenTip(id)?.contains(loc("problem.no_stage")) ?? true, "it has a stage", line: line)
        // For its file's sound: the workspace's first patch and a new Audio cue's levels on it.
        let patch = try XCTUnwrap(store.model?.patches.first, "a new workspace has an output patch", line: line)
        XCTAssertEqual(cue.raw["kind"]?["patch"]?.stringValue, patch.id.raw, line: line)
        XCTAssertEqual(
            normalised(cue.raw["kind"]?["levels"]), normalised(NewCueKind.defaultLevels(patch: patch)), line: line)
    }

    /// A workspace with no stage: the new Video cue has none, and says so as well as its missing file.
    func testAVideoCueAddedWhereThereIsNoStageIsBrokenForThatToo() async throws {
        try await openVideoShow { folder in
            try editShow(folder.appendingPathComponent("Video.openlab")) { ws in
                ws.set("stages", .array([]))
                ws.set(
                    "cue_lists",
                    .array([
                        .object([
                            "id": .string("00000000-0000-0000-0000-0000000000f3"), "name": .string("Main"),
                            "cues": .array([]),
                        ])
                    ]))
            }
        }
        let added = await wc.editor.add(.video)
        let id = try XCTUnwrap(added)
        await soon("no stage") { self.brokenTip(id)?.contains(loc("problem.no_stage")) == true }
        XCTAssertTrue(brokenTip(id)?.contains(loc("problem.no_media")) == true)
    }

    // MARK: Flow 2: a file makes or retargets a Video cue

    /// A movie and a still dropped on the list each make a Video cue named after its file, the
    /// movie with its length; a file chosen for the cue with none retargets it; a sound file is
    /// never a Video cue's target.
    func testAVideoFileDroppedOnTheListOrChosenAsTheTargetMakesOrRetargetsAVideoCue() async throws {
        try await openVideoShow()
        let media = folder.appendingPathComponent("media")
        let movie = media.appendingPathComponent("clip.mov")
        let png = media.appendingPathComponent("still.png")
        let wav = media.appendingPathComponent("tone.wav")
        try writeTestMedia(wav, seconds: 1)
        let plan = try XCTUnwrap(wc.cueList.fileDropPlan([movie, png, wav], item: nil, index: 6))
        XCTAssertEqual(plan, .insert([movie, png, wav], nil, 6), "movies and stills are taken, as sounds are")
        wc.cueList.onFileDrop?(plan, CueListViewController.skipped([movie, png, wav], plan))
        await soon("three cues were made") { self.wc.cueList.roots.count == 9 }
        let made = wc.cueList.roots.suffix(3).map(\.id)
        XCTAssertEqual(made.compactMap { store.model?.cue($0)?.kindType }, ["video", "video", "audio"])
        await soon("each is named after its file") {
            self.cell(made[0], "name") == "clip.mov" && self.cell(made[1], "name") == "still.png"
        }
        await soon("the movie's length") { self.duration(made[0]) == 4 }
        await soon("the still is probed") { self.store.mediaDurations[made[1]]?.picture?.type == "still" }
        XCTAssertEqual(cell(made[1], "duration"), "00:00.00", "a still shows zero time until a length is typed")
        XCTAssertNil(status(made[0]), "playable: no broken mark")

        // A still dropped on a Video cue's row replaces its file; a sound dropped there makes a cue.
        let on = NSOutlineViewDropOnItemIndex
        XCTAssertEqual(
            wc.cueList.fileDropPlan([png], item: wc.cueList.node(Self.empty), index: on), .replace(Self.empty, png))
        XCTAssertEqual(
            wc.cueList.fileDropPlan([wav], item: wc.cueList.node(Self.empty), index: on), .insert([wav], nil, 4))

        // Choose on the cue with no file: the chooser asks for pictures, and the cue follows the file.
        var asked: [NewCueKind] = []
        wc.pickFile = { kind in
            asked.append(kind)
            return movie
        }
        click(Self.empty)
        await soon { self.wc.inspector.chooseButton.isEnabled }
        wc.inspector.chooseButton.performClick(nil)
        await soon("retargeted") { self.cell(Self.empty, "name") == "clip.mov" }
        XCTAssertEqual(asked, [.video])
        await soon("its length") { self.duration(Self.empty) == 4 }
        await soon("no longer broken") { self.status(Self.empty) == nil }

        // A sound chosen for a Video cue is refused with a reason, and nothing changes.
        var notices: [String] = []
        wc.editor.notify = { notices.append($0) }
        await wc.editor.replaceFile(of: Self.still, with: wav)
        XCTAssertEqual(notices, [loc("edit.error.notAPicture")])
        XCTAssertEqual(store.model?.cue(Self.still)?.raw["kind"]?["media"]?.stringValue, "media/still.png")
    }

    /// A Video cue with a still and no duration: its Duration cell reads zero time, not a blank cell (QLab's
    /// list); a movie's reads its length.
    func testAStillWithNoDurationShowsZeroTimeInTheDurationColumn() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        XCTAssertNil(store.model?.cue(Self.still)?.raw["kind"]?["duration"]?.doubleValue, "no duration is set")
        await soon("the cell shows zero time") { self.cell(Self.still, "duration") == "00:00.00" }
        XCTAssertNotEqual(cell(Self.movie, "duration"), "00:00.00", "a movie shows its own length")
    }

    /// The inspector's Duration field reads zero time for a still with no duration, as the list's cell does.
    func testAStillWithNoDurationShowsZeroTimeInTheInspectorToo() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        click(Self.still)
        await soon { self.wc.inspector.cue?.id == Self.still }
        XCTAssertEqual(wc.inspector.durationField.stringValue, "00:00.000")
    }

    /// A still's duration is typed in the list's Duration cell, and emptied again; a movie's is not typed.
    /// Typed into the inspector's Duration field and the list's Duration cell, as the operator types:
    /// a still's duration is set, emptied back to "until stopped" (the cell blank, the still running
    /// past its old length), and 0 means "until stopped" too; a movie's Duration is not typed.
    func testAStillsDurationIsTypedAndClearedAndAMoviesIsNot() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        click(Self.still)
        let inspector = wc.inspector
        await soon { inspector.cue?.id == Self.still && inspector.durationField.isEnabled }
        try typeInto(inspector.durationField, "3")
        await soon("the typed length") { self.duration(Self.still) == 3 }
        XCTAssertEqual(store.model?.cue(Self.still)?.raw["kind"]?["duration"]?.doubleValue, 3)
        try typeInto(inspector.durationField, "")
        await soon("emptied in the inspector: until stopped") { self.cell(Self.still, "duration") == "00:00.00" }
        XCTAssertEqual(store.model?.cue(Self.still)?.raw["kind"]?["duration"], .null)
        XCTAssertEqual(inspector.messageLabel.stringValue, "", "no refusal")

        // The list's cell: set, then emptied.
        XCTAssertTrue(wc.cueList.beginCellEdit(Self.still))
        try typeInto(wc.cueList.cellEditor, "2")
        await soon("typed in the list") { self.duration(Self.still) == 2 }
        XCTAssertTrue(wc.cueList.beginCellEdit(Self.still))
        try typeInto(wc.cueList.cellEditor, "")
        await soon("emptied in the list") { self.cell(Self.still, "duration") == "00:00.00" }
        XCTAssertEqual(store.model?.cue(Self.still)?.raw["kind"]?["duration"], .null)

        // 0 is "until stopped" too (a still ending as it starts would only flash).
        XCTAssertTrue(wc.cueList.beginCellEdit(Self.timedStill))
        try typeInto(wc.cueList.cellEditor, "0")
        await soon("0 clears it") { self.store.model?.cue(Self.timedStill)?.raw["kind"]?["duration"] == .null }
        XCTAssertEqual(cell(Self.timedStill, "duration"), "00:00.00")

        // Both play on past their old lengths until stopped.
        for id in [Self.still, Self.timedStill] { try await perform(.startSelected, on: id) }
        try await play(5)
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "no duration: runs until stopped")
        XCTAssertEqual(status(Self.timedStill), loc("cue.state.running"), "0: runs until stopped")

        XCTAssertFalse(wc.cueList.beginCellEdit(Self.movie), "a movie's length comes from its file")
    }

    /// D with two stills selected puts the caret in the inspector's one Duration field and what is
    /// typed goes to both; with a movie among them D opens nothing (a movie's length is its file's).
    func testDWithSeveralStillsSelectedTypesTheirDurationAndNotWithAMovie() async throws {
        try await openVideoShow()
        await soon {
            [Self.still, Self.timedStill].allSatisfy { self.store.mediaDurations[$0]?.picture?.type == "still" }
        }
        let window = try XCTUnwrap(wc.window)
        let inspector = wc.inspector
        wc.cueList.selectAsUser([Self.still, Self.timedStill])
        await soon { inspector.isBatch }
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        XCTAssertTrue(wc.cueList.beginEditFromKey("duration"))
        XCTAssertTrue(inspector.durationField.currentEditor() != nil, "the Duration field has the caret")
        try typeInto(inspector.durationField, "4")
        await soon("both take it") {
            [Self.still, Self.timedStill].allSatisfy {
                self.store.model?.cue($0)?.raw["kind"]?["duration"]?.doubleValue == 4
            }
        }
        XCTAssertEqual(duration(Self.still), 4)
        XCTAssertEqual(duration(Self.timedStill), 4)

        wc.cueList.selectAsUser([Self.still, Self.movie])
        await soon { inspector.isBatch && !inspector.durationField.isEnabled }
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        XCTAssertTrue(wc.cueList.beginEditFromKey("duration"), "the key is taken")
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "and opens nothing")
    }

    /// Types `text` into `view` through the window's field editor, as the keyboard does: the text
    /// there is selected and replaced (emptied for ""), then Return.
    func typeInto(_ view: NSView, _ text: String) throws {
        let window = try XCTUnwrap(wc.window)
        if (view as? NSControl)?.currentEditor() == nil {
            XCTAssertTrue(window.makeFirstResponder(view), "the field takes the focus")
        }
        let editor = try XCTUnwrap(window.firstResponder as? NSTextView, "typing in a field")
        editor.selectAll(nil)
        editor.deleteBackward(nil)
        if !text.isEmpty { editor.insertText(text, replacementRange: editor.selectedRange()) }
        let enter = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36))
        window.sendEvent(enter)
    }

    /// A movie dropped on an empty tile of a cart is a Video cue there, on the first stage; its start button
    /// plays it: the tile shows the running mark, its time and bar, the picture is on the stage, and panic
    /// ends both. The tile then takes no second file.
    func testAMovieDroppedOnACartTileShowsAndPlaysThere() async throws {
        try await openVideoShow()
        let cart = ModelID(UUID().uuidString.lowercased())
        guard
            case .success = await store.send(
                command: .addCart(id: cart, name: "Spots", index: 1, grid: CartGrid(rows: 4, columns: 4)))
        else { return XCTFail("add cart") }
        await soon("the cart") { self.store.model?.cueLists.count == 2 }
        wc.cueList.showList(cart)
        wc.window?.layoutIfNeeded()
        let grid = wc.cueList.cartGrid
        await soon("its tiles") { self.wc.cueList.showsCart && grid.tiles.count == 16 }
        let at = CartPosition(row: 2, column: 3)
        let tile = try XCTUnwrap(grid.tile(at: at))
        let movie = folder.appendingPathComponent("media/clip.mov")
        XCTAssertTrue(grid.drop(.files([movie]), at: at))
        await soon("a cue on the tile") { tile.content.id != nil }
        let id = try XCTUnwrap(tile.content.id)
        let cue = try XCTUnwrap(store.model?.cue(id))
        XCTAssertEqual(cue.kindType, "video")
        XCTAssertEqual(cue.cartPosition, at)
        XCTAssertEqual(cue.raw["kind"]?["stage"]?.stringValue, Self.stage.raw)
        XCTAssertTrue(tile.content.title.hasSuffix("clip.mov"), tile.content.title)
        await soon("the movie's length") { CueTime.parse(tile.content.time) == 4 }
        XCTAssertNil(tile.content.broken)
        XCTAssertNotNil(tile.content.kindIcon)

        tile.startButton.onPress?()
        tile.startButton.onRelease?()
        await soon("running") { self.store.cueStates[id]?.state == .running }
        try await play(1)
        await soon("the tile counts") { abs((CueTime.parse(tile.content.time) ?? -1) - 1) < 0.2 }
        XCTAssertEqual(tile.content.stateLabel, CueStateStyle.style(for: .running).label)
        XCTAssertNotNil(tile.content.progress)
        let shown = await shownFrame()
        XCTAssertEqual(Double(try XCTUnwrap(shown)), 25, accuracy: 4, "the picture is a second in")
        XCTAssertFalse(grid.drop(.files([movie]), at: at), "the tile is taken")

        await app.perform(.pauseAll).value
        try await play(1)
        await soon("paused") { tile.content.stateLabel == CueStateStyle.style(for: .paused).label }
        XCTAssertEqual(CueTime.parse(tile.content.time) ?? -1, 1, accuracy: 0.2, "the time stands still")
        guard
            case .success = await store.send(
                command: .setProperty(id, .kindFields(["last_slice_play_count": SlicePlay.endless.json])))
        else { return XCTFail("loop") }
        await app.perform(.resumeAll).value
        // Past its four seconds: it is in its next pass.
        try await play(4)
        await soon("it plays on, looping") { self.store.cueStates[id]?.state == .running }
        XCTAssertNotNil(tile.content.progress)

        await app.perform(.panic).value
        try await play(5)
        await soon("ended") { self.store.cueStates[id]?.state == .idle && tile.content.progress == nil }
        XCTAssertEqual(CueTime.parse(tile.content.time), 4, "its length again")
        let after = await shownFrame()
        XCTAssertNil(after, "the stage is black again")
    }

    // MARK: Flow 3: GO and the transport

    /// GO on the movie: the row counts up as the picture plays from its first frame, and the cue
    /// ends at its last frame, the row back to its length.
    func testGOPlaysTheMovieTheRowCountsUpAndTheCueEndsAtItsLastFrame() async throws {
        try await openVideoShow()
        click(Self.movie)
        try await go()
        await soon("running") { self.status(Self.movie) == loc("cue.state.running") }
        let first = await shownFrame()
        XCTAssertLessThanOrEqual(first ?? 99, 1, "from its first frame")
        try await play(1)
        expectRowTime(Self.movie, 1, "the row counts up")
        let second = await shownFrame()
        let frame = try XCTUnwrap(second)
        XCTAssertEqual(Double(frame), 25, accuracy: 3, "the picture is a second in")
        try await play(2.9)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"), "still playing before its end")
        try await play(0.2)
        await soon("ended at its last frame") { self.status(Self.movie) == nil }
        XCTAssertEqual(duration(Self.movie), 4, "the row reads its length again")
        let after = await shownFrame()
        XCTAssertNil(after, "the stage is black again")
    }

    /// A still shows until stopped; a still with a typed duration ends after it.
    func testAStillShowsUntilStoppedAndOneWithADurationEndsAfterIt() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        click(Self.still)
        try await go()
        try await play(10)
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "a still runs until stopped")
        let shown = await shownFrame()
        XCTAssertEqual(shown, 0, "showing the still")
        expectRowTime(Self.still, 10, "the row counts up")
        try await perform(.stopSelected, on: Self.still)
        await soon("stopped") { self.status(Self.still) == nil }

        XCTAssertEqual(duration(Self.timedStill), 2, "the typed length")
        click(Self.timedStill)
        try await go()
        try await play(1.9)
        XCTAssertEqual(status(Self.timedStill), loc("cue.state.running"))
        try await play(0.2)
        await soon("ended after its duration") { self.status(Self.timedStill) == nil }
    }

    /// #674 flow 3: a stage's size is changed in its editor while a cue plays on it: the
    /// picture follows at once (fitted to the square stage, black above and below the card) and
    /// the cue plays on, its row still running.
    func testTheSizeChangedWhileACuePlaysOnTheStageThePictureFollowsWithoutTheCueStopping() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        click(Self.still)
        try await go()
        try await play(0.5)
        let red: [UInt8] = [255, 0, 0, 255]
        let black: [UInt8] = [0, 0, 0, 255]
        func colours() async -> [[UInt8]] {
            guard
                case .success(let ok) = await store.client.send({
                    .request(id: $0, .stageProbe(stage: Self.stage, points: [[0.25, 0.05], [0.25, 0.4]]))
                }),
                case .stageProbe(_, let colours)? = ok.data
            else { return [] }
            return colours
        }
        let wide = await colours()
        XCTAssertEqual(wide.last, red, "the card fills the wide stage")
        let sc = WorkspaceSettingsWindowController(store: store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        let pane = sc.videoPane
        await soon("the Video page lists the stages") { pane.sizeLabels.count == 2 }
        let editor = sc.openStageEditor(Self.stage)
        editor.resizeClicked()
        let dialog = try XCTUnwrap(editor.resizeDialog)
        dialog.keepShapeCheck.state = .off
        dialog.widthField.stringValue = "1080"
        dialog.okClicked()
        await editor.editing?.value
        await soon("the row shows the square stage") {
            await pane.refresh()
            return pane.shown?.first?.width == 1080
        }
        XCTAssertEqual(pane.sizeLabels[0].stringValue, "1080 × 1080")
        try await play(0.2)
        let square = await colours()
        XCTAssertEqual(square, [black, red], "the card fitted across the square stage")
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "the cue plays on")
        let frame = await shownFrame()
        XCTAssertNil(frame, "the card's barcode row is now in the black above it")
        try await play(1)
        XCTAssertEqual(status(Self.still), loc("cue.state.running"))
    }

    /// A paused Video cue moved by its Active Cues row shows the frame of the point it was moved to, and stays
    /// paused (the test movie's frames carry their numbers, 25 a second).
    func testFlow3APausedVideoCueShowsTheFrameOfTheNewPoint() async throws {
        try await openVideoShow()
        guard case .success = await store.setStageDisplay(Self.stage, display: "V1") else {
            return XCTFail("display")
        }
        click(Self.movie)
        try await go()
        try await play(0.5)
        _ = await store.transport(.pause(cue: Self.movie))
        try await play(0)
        func frame() async -> Int {
            guard case .success(let ok) = await engine.request(.displayProbe(display: "V1", points: [[0.5, 0.5]])),
                case .stageProbe(let number, _)? = ok.data
            else { return -1 }
            return number.map(Int.init) ?? -1
        }
        wc.setVisible(.sidebar, true)
        wc.sidebar.showTab(1)
        await soon("the paused movie has a row") {
            self.wc.sidebar.scrubSpan(Self.movie) != nil && self.store.cueStates[Self.movie]?.state == .paused
        }
        wc.window?.layoutIfNeeded()
        let row = try XCTUnwrap(wc.sidebar.activeCues.firstIndex(of: Self.movie))
        let cell = try XCTUnwrap(
            wc.sidebar.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell)
        cell.layoutSubtreeIfNeeded()
        cell.mouseDown(with: try cell.mouse(.leftMouseDown, at: 0.75))
        cell.enclosingScrollView?.mouseUp(with: try cell.mouse(.leftMouseUp, at: 0.75))
        // 4 s long: 3 s in is frame 75.
        var shown = -1
        let there = await eventually {
            try? await self.play(0.05)
            shown = await frame()
            return abs(shown - 75) <= 1 && abs((self.store.progress[Self.movie]?.elapsed ?? 0) - 3) < 0.1
        }
        XCTAssertTrue(there, "the display shows frame \(shown)")
        XCTAssertEqual(store.cueStates[Self.movie]?.state, .paused)
        XCTAssertEqual(store.progress[Self.movie]?.elapsed ?? -1, 3, accuracy: 0.1)
    }

    /// A still with a length moves by its row like any cue with one.
    func testFlow6AStillWithALengthMoves() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.timedStill]?.picture?.type == "still" }
        click(Self.timedStill)
        try await go()
        try await play(0.5)
        await soon("it has a row that can move") { self.wc.sidebar.scrubSpan(Self.timedStill) != nil }
        let length = try XCTUnwrap(wc.sidebar.scrubSpan(Self.timedStill)).length
        try wc.activeRow(Self.timedStill).click(at: 0.75)
        await sync()
        try await play(0.1)
        await soon("moved to three quarters: \(store.progress[Self.timedStill]?.elapsed ?? -1) of \(length)") {
            abs((self.store.progress[Self.timedStill]?.elapsed ?? 0) - (0.75 * length + 0.1)) < 0.05
        }
    }

    /// A still with no length has a row, no line, and a press on it tells nothing.
    func testFlow9AnEndlessStillHasNoLineAndAPressSendsNothing() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        var told: [TransportAction] = []
        wc.onCueAction = { told.append($0) }
        click(Self.still)
        try await go()
        try await play(1)
        await soon("the still has a row") { self.wc.sidebar.activeCues.contains(Self.still) }
        let cell = try wc.activeRow(Self.still)
        cell.mouseMoved(with: try cell.mouse(.mouseMoved, at: 0.5))
        XCTAssertTrue(cell.line.isHidden)
        try cell.click(at: 0.75)
        XCTAssertNil(wc.sidebar.scrubHold)
        XCTAssertEqual(told, [])
    }

    /// #642 flow: a stage's Remove on the Video page while a cue plays on it is refused: the page
    /// shows the engine's reason (the stage and the cue), the row stays, and the display still
    /// shows the picture.
    func testRemovingAStageOnTheVideoPageWhileACuePlaysOnItIsRefusedWithTheReason() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        guard case .success = await store.setStageDisplay(Self.stage, display: "V1") else {
            return XCTFail("display")
        }
        click(Self.still)
        try await go()
        try await play(0.5)
        func displayFrame() async -> UInt16? {
            guard case .success(let ok) = await engine.request(.displayProbe(display: "V1", points: [[0.5, 0.5]])),
                case .stageProbe(let frame, _)? = ok.data
            else { return nil }
            return frame
        }
        let before = await displayFrame()
        XCTAssertEqual(before, 0, "the still on V1")
        let sc = WorkspaceSettingsWindowController(store: store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        let pane = sc.videoPane
        await soon("the Video page lists the stages") { pane.removeButtons.count == 2 }
        pane.presentAlert = { _ in .alertSecondButtonReturn }  // Delete, if it asks
        pane.removeButtons[0].performClick(nil)
        await pane.pending?.value
        await soon("the engine's reason is shown") { !pane.messageLabel.stringValue.isEmpty }
        XCTAssertEqual(pane.messageLabel.stringValue, String(format: loc("settings.video.inUse"), "Stage 1", "2"))
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 1", "Side screen"], "the row stays")
        XCTAssertEqual(store.model?.stages.count, 2)
        try await play(0.2)
        let after = await displayFrame()
        XCTAssertEqual(after, 0, "the picture stays up")
        XCTAssertEqual(status(Self.still), loc("cue.state.running"))
    }

    /// Pause holds the frame and the row's time; resume plays on; load and load to time ready the
    /// cue (the row shows it loaded); GO from a time starts the picture there; panic stops it.
    func testStopPauseResumePanicLoadAndLoadToTimeActOnAVideoCueAsOnAnAudioCue() async throws {
        try await openVideoShow()
        click(Self.movie)
        try await go()
        try await play(1)
        // A running cue's file is not replaced, in words for any file cue.
        var notices: [String] = []
        wc.editor.notify = { notices.append($0) }
        await wc.editor.replaceFile(of: Self.movie, with: folder.appendingPathComponent("media/still.png"))
        XCTAssertEqual(notices, [loc("edit.error.replaceBusy")])
        XCTAssertFalse(notices.joined().lowercased().contains("audio"), "\(notices)")
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("paused") { self.status(Self.movie) == loc("cue.state.paused") }
        expectRowTime(Self.movie, 1, "the row holds where it paused")
        let frame = await shownFrame()
        try await play(1)
        expectRowTime(Self.movie, 1, "and still holds a second later")
        let heldFrame = await shownFrame()
        XCTAssertEqual(heldFrame, frame, "the picture holds its frame")
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("resumed") { self.status(Self.movie) == loc("cue.state.running") }
        try await play(0.5)
        expectRowTime(Self.movie, 1.5, "it counts on from where it paused")
        try await perform(.stopSelected, on: Self.movie)
        await soon("stopped") { self.status(Self.movie) == nil }

        try await perform(.loadSelected, on: Self.movie)
        await soon("loaded") { self.status(Self.movie) == loc("cue.state.loaded") }
        XCTAssertNil(wc.applyLoadTime("2", to: Self.movie))
        await sync()
        try await play(0)
        await soon("loaded to 2 s") { self.status(Self.movie) == loc("cue.state.loaded") }
        try await perform(.startSelected, on: Self.movie)
        await soon { self.status(Self.movie) == loc("cue.state.running") }
        try await play(0.5)
        expectRowTime(Self.movie, 2.5, "it started from 2 s")
        let probed = await shownFrame()
        let there = try XCTUnwrap(probed)
        XCTAssertEqual(Double(there), 62, accuracy: 3, "the picture too")

        wc.onPanic?()
        await soon("panic stopped it") {
            try? await self.play(0.5)
            return self.status(Self.movie) == nil
        }
        await soon("and the picture went") { await self.shownFrame() == nil }
    }

    /// A key as the app's key monitor gets it (`handleKeyDown` is the monitor's body).
    private func key(_ chars: String, code: UInt16) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
    }

    /// #708 flow: the app keeps the keys while a stage covers its display: GO, the other transport
    /// keys and Esc act though the app's windows cannot be seen. The keys go through the app's key
    /// monitor, which acts for the front workspace whether or not its windows are visible; the stage
    /// host's windows never take the keys (`tests/output_window.rs`). Also #795 S4 on a freshly
    /// started engine and stage host (this is their first picture): Esc stops the playing Video
    /// cue and takes the stage away.
    func testTheAppKeepsTheKeysWhileAStageCoversItsDisplayEscGOAndTheTransportKeysAct() async throws {
        try await openVideoShow()
        guard case .success = await store.setStageDisplay(Self.stage, display: "V1") else {
            return XCTFail("the stage on V1")
        }
        click(Self.movie)
        XCTAssertNil(app.handleKeyDown(try key(" ", code: 49)), "GO takes the space bar")
        await sync()
        await soon("GO played the movie") { self.status(Self.movie) == loc("cue.state.running") }
        try await play(1)
        await soon("the picture covers its display") {
            guard self.store.stageState(Self.stage) == "shown",
                case .success(let ok) = await self.engine.request(.displayProbe(display: "V1", points: [[0.5, 0.5]])),
                case .stageProbe(let frame, _)? = ok.data
            else { return false }
            return frame != nil
        }
        // Pause and resume the movie, selected again after GO moved on (this show's key: P).
        click(Self.movie)
        XCTAssertNil(app.handleKeyDown(try key("p", code: 35)))
        await soon("P paused it") { self.status(Self.movie) == loc("cue.state.paused") }
        let held = await shownFrame()
        XCTAssertNotNil(held, "a picture is on V1 while paused, not black")
        try await play(1)
        let stillHeld = await shownFrame()
        XCTAssertEqual(stillHeld, held, "the picture holds its frame")
        XCTAssertNil(app.handleKeyDown(try key("p", code: 35)))
        await soon("P resumed it") { self.status(Self.movie) == loc("cue.state.running") }
        try await play(0.5)
        // Esc while it plays: panicked (faded over the panic time), then the stage is taken away.
        var beeps = 0
        app.beep = { beeps += 1 }
        let esc = try key("\u{1b}", code: 53)
        XCTAssertTrue(app.handleKeyDown(esc) === esc, "Esc goes on to the responder too")
        await soon("Esc panicked it") {
            try? await self.play(0.5)
            return self.status(Self.movie) == nil
        }
        await soon("and took the stage away") {
            let frame = await self.shownFrame()
            return frame == nil && self.store.stageState(Self.stage) == "hidden"
        }
        XCTAssertEqual(store.videoOutputs.stages.first { $0.stage == Self.stage }?.panicked, true)
        XCTAssertEqual(beeps, 0, "no beep")
    }

    // MARK: Flow 4: the I/O tab

    /// The I/O tab of a Video cue: its file, the format the probe read, the stage and its size (a
    /// movie with no sound has no sound-format or output-patch row); a still shows its format; stage
    /// none breaks the cue, which says why and does not play.
    func testTheIOTabShowsTheFileFormatStageAndAudioPatchAndStageNoneBreaksTheCue() async throws {
        try await openVideoShow()
        click(Self.movie)
        let inspector = wc.inspector
        await soon("the inspector shows the movie") { inspector.cue?.id == Self.movie }
        let io = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "io" })
        inspector.tabView.selectTabViewItem(io)
        let v = inspector.videoIO
        XCTAssertEqual(
            v.filePath.url?.standardizedFileURL.path,
            folder.appendingPathComponent("media/clip.mov").standardizedFileURL.path)
        XCTAssertFalse(v.filePath.isHidden)
        await soon("the format") {
            v.formatLabel.stringValue
                == String(format: loc("inspector.io.videoFormat"), loc("inspector.io.codec.h264"), "288 × 160", "25")
        }
        let stage1 = "Stage 1 (\(String(format: loc("video.route.noDisplayNamed"), "Output 1")))"
        XCTAssertEqual(v.stagePopup.titleOfSelectedItem, stage1)
        XCTAssertEqual(v.stageSizeLabel.stringValue, "1920 × 1080")
        XCTAssertEqual(stageMenu(v).filter { $0.hasPrefix("Stage 1") || $0.hasPrefix("Side screen") }.count, 2)
        XCTAssertEqual(v.soundRow?.isHidden, true, "this movie has no sound")
        XCTAssertEqual(v.patchRow?.isHidden, true)
        XCTAssertTrue(v.stagePopup.isEnabled)
        inspector.view.layoutSubtreeIfNeeded()
        for c in [v.filePath.box, v.formatLabel, v.stagePopup] as [NSView] {
            XCTAssertLessThan(c.convert(c.bounds, to: io.view).minX, 130, "each row starts beside its label")
        }

        // The side screen: its size follows.
        pickStage(try XCTUnwrap(stageMenu(v).first { $0.hasPrefix("Side screen (") }), v)
        await soon("on the side screen") {
            self.store.model?.cue(Self.movie)?.raw["kind"]?["stage"]?.stringValue == Self.side.raw
        }
        await soon { v.stageSizeLabel.stringValue == "1280 × 720" }

        // None: broken with that reason, and GO does not play it.
        pickStage(loc("inspector.io.stageNone"), v)
        await soon("broken: no stage") { self.brokenTip(Self.movie)?.contains(loc("problem.no_stage")) == true }
        XCTAssertEqual(v.stagePopup.titleOfSelectedItem, loc("inspector.io.stageNone"))
        XCTAssertEqual(v.stageSizeLabel.stringValue, "")
        try await perform(.startSelected, on: Self.movie)
        try await play(0.5)
        XCTAssertNotEqual(status(Self.movie), loc("cue.state.running"), "a cue on no stage does not play")
        let side = await shownFrame(Self.side)
        XCTAssertNil(side)

        // A still's format; an Audio cue's I/O tab has the patch alone, on.
        click(Self.still)
        await soon("the still's format") {
            v.formatLabel.stringValue
                == String(format: loc("inspector.io.stillFormat"), loc("inspector.io.still.png"), "288 × 160")
        }
        let audio = await wc.editor.add(.audio)
        let audioID = try XCTUnwrap(audio)
        click(audioID)
        await soon { inspector.cue?.id == audioID }
        XCTAssertTrue(inspector.outputPatchPopup.isEnabled)
        XCTAssertTrue(v.videoRows.allSatisfy(\.isHidden))
        XCTAssertEqual(v.soundRow?.isHidden, true, "a new Audio cue has no file, so no format to show")
        XCTAssertEqual(v.patchRow?.isHidden, false)
    }

    // MARK: The clock (QLab 5 manual p. 211)

    /// The I/O tab of `id`, with its controls.
    func ioTab(_ id: ModelID) async throws -> VideoIOControls {
        let inspector = wc.inspector
        click(id)
        await soon("the inspector shows the cue") { inspector.cue?.id == id }
        let io = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "io" })
        inspector.tabView.selectTabViewItem(io)
        return inspector.videoIO
    }

    func clock(_ id: ModelID) -> String? { store.model?.cue(id)?.raw["kind"]?["clock"]?.stringValue }

    static let clockTitles = [loc("inspector.io.clock.video"), loc("inspector.io.clock.audio")]

    /// A pick from the clock pop-up, as the operator makes it.
    func pickClock(_ v: VideoIOControls, _ clock: VideoClock, line: UInt = #line) {
        XCTAssertTrue(v.clockPopup.isEnabled, "the pop-up is on", line: line)
        v.clockPopup.selectItem(withTitle: loc("inspector.io.clock.\(clock.rawValue)"))
        XCTAssertTrue(v.clockPopup.sendAction(v.clockPopup.action, to: v.clockPopup.target), line: line)
    }

    /// Clock flow 1: a Video cue with a movie, and one with a still, on the I/O tab: the clock
    /// pop-up sits at the right of the format line, on screen, with the two clocks and the video
    /// clock chosen (the show's cues store none: a new cue's), and on.
    func testClock1AVideoCueWithAFileShowsTheClockPopUpBesideItsFormatOnTheVideoClock() async throws {
        try await openVideoShow()
        for id in [Self.movie, Self.still] {
            let v = try await ioTab(id)
            await soon("the format") { !v.formatLabel.stringValue.isEmpty }
            XCTAssertEqual(v.videoRows.first?.isHidden, false, "the format row is shown")
            XCTAssertFalse(v.clockPopup.isHiddenOrHasHiddenAncestor)
            XCTAssertEqual(v.clockPopup.itemTitles, Self.clockTitles)
            XCTAssertEqual(v.clockPopup.titleOfSelectedItem, loc("inspector.io.clock.video"), "\(id)")
            XCTAssertTrue(v.clockPopup.isEnabled)
            // Beside the format, at the row's right, on the same line.
            v.clockPopup.window?.layoutIfNeeded()
            let popup = v.clockPopup.convert(v.clockPopup.bounds, to: nil)
            let format = v.formatLabel.convert(v.formatLabel.bounds, to: nil)
            let row = try XCTUnwrap(v.stagePopup.superview).convert(
                try XCTUnwrap(v.stagePopup.superview).bounds, to: nil)
            XCTAssertGreaterThanOrEqual(popup.minX, format.maxX, "right of the format")
            XCTAssertEqual(popup.maxX, row.maxX, accuracy: 1, "at the row's right, as the stage row ends")
            XCTAssertLessThan(abs(popup.midY - format.midY), popup.height / 2, "on the format's line")
            XCTAssertEqual(clock(id), "video", "the show file stores none: the default")
        }
    }

    /// Clock flow 2: on the video clock, the audio clock picked: the pop-up shows it, it is
    /// stored, the window marks the show changed; undo returns the video clock to the pop-up.
    func testClock2PickingTheAudioClockShowsItMarksTheShowChangedAndUndoReturnsTheVideoClock() async throws {
        try await openVideoShow()
        let v = try await ioTab(Self.movie)
        XCTAssertFalse(wc.window?.isDocumentEdited ?? true, "an unchanged show")
        pickClock(v, .audio)
        await soon("stored") { self.clock(Self.movie) == "audio" }
        XCTAssertEqual(v.clockPopup.titleOfSelectedItem, loc("inspector.io.clock.audio"))
        await soon("the show is marked changed") { self.wc.window?.isDocumentEdited == true }
        _ = await store.undo()
        await soon("undo") {
            self.clock(Self.movie) == "video" && v.clockPopup.titleOfSelectedItem == loc("inspector.io.clock.video")
        }
        // The same clock again sends nothing: no step to undo.
        pickClock(v, .video)
        try await play(0)
        XCTAssertEqual(clock(Self.movie), "video")
    }

    /// Clock flow 3: the audio clock saved and the show reopened from a copy, then the cue copied
    /// and pasted: the pop-up shows the audio clock each time. A show whose cues store no clock
    /// (the test show) opens on the video clock (flow 1).
    func testClock3TheClockIsKeptThroughSaveReopenAndCopyPaste() async throws {
        try await openVideoShow()
        var v = try await ioTab(Self.movie)
        pickClock(v, .audio)
        await soon("stored") { self.clock(Self.movie) == "audio" }
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        let text = try String(contentsOf: folder.appendingPathComponent("Video.openlab"), encoding: .utf8)
        XCTAssertTrue(text.contains("\"clock\": \"audio\""), "the file holds it")

        // Reopened: the copy's window shows the audio clock.
        let copy = engine.folder.appendingPathComponent("reopened-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: folder, to: copy)
        app.closeAllWindows()
        let reopenPath = copy.appendingPathComponent("Video.openlab").path
        guard case .success(let opened) = await app.session.open(path: reopenPath) else { return XCTFail("reopen") }
        doc = opened
        try await windowUp()
        v = try await ioTab(Self.movie)
        XCTAssertEqual(clock(Self.movie), "audio")
        XCTAssertEqual(v.clockPopup.titleOfSelectedItem, loc("inspector.io.clock.audio"), "reopened")

        // Copied and pasted: the new cue shows the audio clock too.
        let board = NSPasteboard.withUniqueName()
        wc.editor.pasteboard = board
        let copied = await wc.editor.copySelection(of: [Self.movie])
        XCTAssertTrue(copied)
        let before = Set(store.model?.cueLists.first?.cues.map(\.id) ?? [])
        await wc.editor.paste(after: [Self.movie])
        var pasted: ModelID?
        await soon("pasted") {
            pasted = self.store.model?.cueLists.first?.cues.map(\.id).first { !before.contains($0) }
            return pasted != nil
        }
        let new = try XCTUnwrap(pasted)
        XCTAssertEqual(clock(new), "audio")
        v = try await ioTab(new)
        XCTAssertEqual(v.clockPopup.titleOfSelectedItem, loc("inspector.io.clock.audio"), "pasted")
    }

    /// Clock flow 6: a cue on the video clock whose stage has no display: the pop-up stays on,
    /// GO plays it against the engine's clock to its end, and no warning is listed.
    func testClock6ACueOnTheVideoClockWithNoDisplayPlaysAsBeforeWithNoWarning() async throws {
        try await openVideoShow()
        let v = try await ioTab(Self.movie)
        XCTAssertTrue(
            v.stagePopup.titleOfSelectedItem?.contains(String(format: loc("video.route.noDisplayNamed"), "Output 1"))
                == true, "its stage has no display")
        XCTAssertEqual(v.clockPopup.titleOfSelectedItem, loc("inspector.io.clock.video"))
        XCTAssertTrue(v.clockPopup.isEnabled)
        try await go()
        await soon("playing") { self.status(Self.movie) == loc("cue.state.running") }
        try await play(1)
        let frame = await shownFrame()
        XCTAssertEqual(Double(frame ?? 0), 25, accuracy: 2, "the frame the engine's clock has reached")
        try await play(3.2)
        await soon("ended at its length") { self.status(Self.movie) != loc("cue.state.running") }
        XCTAssertEqual(warningRows(Self.movie).count, 0, "no warning about it")
    }

    /// Clock flow 7: in Show Mode the inspector is not shown, and GO plays a cue on the video
    /// clock as in Edit Mode: from its first frame, ending at its length.
    func testClock7InShowModeACueOnTheVideoClockPlaysAsInEditMode() async throws {
        try await openVideoShow()
        XCTAssertEqual(clock(Self.movie), "video")
        click(Self.movie)
        wc.setShowMode(true)
        await soon { self.store.showMode }
        XCTAssertFalse(wc.isVisible(.inspector), "the inspector is not shown")
        try await go()
        await soon("playing") { self.status(Self.movie) == loc("cue.state.running") }
        try await play(1)
        let frame = await shownFrame()
        XCTAssertEqual(Double(frame ?? 0), 25, accuracy: 2, "in step with the engine's clock")
        try await play(3.2)
        await soon("ended at its length") { self.status(Self.movie) != loc("cue.state.running") }
    }

    /// The frame `stage`'s monitor window shows at 640 x 360 (nil: none, or no window open), read
    /// back from the stage host.
    func monitorFrame(_ stage: ModelID = VideoCueTests.stage) async -> UInt16? {
        guard
            case .success(let ok) = await store.client.send({
                .request(id: $0, .monitorProbe(stage: stage, width: 640, height: 360, points: [[0.5, 0.5]]))
            }),
            case .stageProbe(let frame, _)? = ok.data
        else { return nil }
        return frame
    }

    /// #648 flows 1, 2 and 5 from a Video cue's I/O tab: the watch button beside its stage opens the
    /// stage's monitor window; GO plays the movie and the window shows the frame the stage shows;
    /// Show Mode leaves the window as it is. A cue on no stage has the button off.
    func testTheMonitorButtonOnAVideoCuesIOTabOpensItsStageAndShowsTheSameFramesAsTheDisplay() async throws {
        try await openVideoShow()
        click(Self.movie)
        let inspector = wc.inspector
        await soon("the inspector shows the movie") { inspector.cue?.id == Self.movie }
        let io = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "io" })
        inspector.tabView.selectTabViewItem(io)
        let v = inspector.videoIO
        XCTAssertEqual(v.monitorButton.title, loc("inspector.io.monitor"))
        XCTAssertTrue(v.monitorButton.isEnabled)
        XCTAssertTrue(v.monitorButton.superview === v.stagePopup.superview, "beside the stage pop-up")
        v.monitorButton.performClick(nil)
        await soon("the monitor is open") {
            // Pushes are spaced by the engine's clock, which stands still here: read them.
            await self.store.refreshVideoOutputs()
            return self.store.videoOutputs.stages.first { $0.stage == Self.stage }?.monitor == true
        }
        XCTAssertEqual(inspector.messageLabel.stringValue, "")
        try await go()
        try await play(1.0)
        let onStage = await shownFrame()
        let watched = await monitorFrame()
        XCTAssertNotNil(onStage, "the movie plays")
        XCTAssertEqual(watched, onStage, "the window shows the stage's frame")
        // Show Mode: the window stays as it is, and keeps up.
        wc.setShowMode(true)
        await soon { self.store.showMode }
        try await play(0.5)
        await store.refreshVideoOutputs()
        XCTAssertEqual(store.videoOutputs.stages.first { $0.stage == Self.stage }?.monitor, true)
        let later = await monitorFrame()
        let laterOnStage = await shownFrame()
        XCTAssertEqual(later, laterOnStage)
        XCTAssertNotEqual(later, watched, "it moves on with the movie")
        wc.setShowMode(false)
        // A cue on no stage: nothing to watch.
        click(Self.noStage)
        await soon("the inspector shows the cue on no stage") { inspector.cue?.id == Self.noStage }
        XCTAssertFalse(v.monitorButton.isEnabled)
    }

    // MARK: Flow 5: missing file, relink, Show Mode

    /// A movie that goes missing shows the missing-file mark and reason; Find Missing Files lists
    /// it, finds it in a folder, relinks it, and the cue plays again.
    func testAMissingVideoFileShowsTheMarkAndReasonAndRelinkFindsIt() async throws {
        try await openVideoShow()
        let file = folder.appendingPathComponent("media/clip.mov")
        let moved = engine.folder.appendingPathComponent("found-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: moved, withIntermediateDirectories: true)
        try FileManager.default.moveItem(at: file, to: moved.appendingPathComponent("clip.mov"))
        await soon("missing") {
            try? await self.play(0.5)
            return self.brokenTip(Self.movie)?.contains("clip.mov") == true
                && (self.store.problems[Self.movie] ?? []).contains { $0.type == "media_missing" }
        }
        XCTAssertTrue(missingMark(Self.movie), "the Target column's missing mark")
        XCTAssertEqual(MissingFilesWindowController.missingCues(in: store).map(\.id), [Self.movie])
        app.pickFolderURL = { moved }
        let tool = wc.missingFiles
        tool.presentSheet = { _ in }
        await app.findMissingFiles(on: store)
        XCTAssertEqual(tool.rows.map(\.cue), [Self.movie], "the Video cue is listed")
        XCTAssertEqual(tool.rows.first?.ticked, true)
        XCTAssertEqual(
            tool.rows.first?.chosen.map { URL(fileURLWithPath: $0).standardizedFileURL.path },
            moved.appendingPathComponent("clip.mov").standardizedFileURL.path)
        await tool.relink()
        tool.close()
        await soon("relinked") {
            self.store.model?.cue(Self.movie)?.raw["kind"]?["media"]?.stringValue?.hasSuffix("clip.mov") == true
                && self.status(Self.movie) == nil
        }
        XCTAssertFalse(missingMark(Self.movie))
        click(Self.movie)
        try await go()
        await soon { self.status(Self.movie) == loc("cue.state.running") }
    }

    /// In Show Mode GO plays a Video cue; a movie that cannot be decoded part way breaks only its
    /// own cue, with the reason in its row and a warning in the footer, while the other plays on.
    func testInShowModeGOPlaysVideoAndADecodeFailureBreaksOnlyThatCueWithAFooterNotice() async throws {
        try await openVideoShow { folder in
            // ProRes: each frame stands alone, so cutting the file removes the frames after the cut
            // while the index still promises them: it probes as playable and fails as it plays.
            let doomed = folder.appendingPathComponent("media/\(Self.longName)")
            try makeTestMedia(doomed, codec: "prores", frames: 250)
            let bytes = try Data(contentsOf: doomed)
            try bytes.prefix(bytes.count / 5).write(to: doomed)
            try writeTestMedia(folder.appendingPathComponent("media/clip.mov"), seconds: 10)
        }
        await soon("the damaged movie still probes") { self.store.mediaDurations[Self.long]?.picture != nil }
        wc.setShowMode(true)
        await soon { self.store.showMode }
        click(Self.movie)
        try await go()
        await soon("GO plays in Show Mode") { self.status(Self.movie) == loc("cue.state.running") }
        try await perform(.startSelected, on: Self.long)
        var broke = false
        for _ in 0..<20 where !broke {
            try await play(0.25)
            _ = await shownFrame(Self.side)  // a failure is reported after a draw
            try await play(0)
            broke = status(Self.long) == loc("cue.state.broken")
        }
        XCTAssertTrue(broke, "the damaged movie breaks")
        XCTAssertTrue(brokenTip(Self.long)?.contains(loc("broken.decode_failed")) == true)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"), "the other cue plays on")
        await soon("the footer counts it") { !self.wc.footer.warningsButton.isHidden }
        // One warning (#770): the cue's own entry, saying why in the engine's words; the engine's
        // notice of the same failure is not a second entry.
        await soon("the engine's reason arrived") {
            self.store.runtimeWarnings.contains { $0.json["code"]?.stringValue == "video_decode_failed" }
        }
        let rows = WarningRows.make(store: store)
        let failed = rows.filter { $0.cue == Self.long }
        XCTAssertEqual(failed.count, 1, "\(rows)")
        XCTAssertEqual(failed.first?.cue, Self.long)
        XCTAssertEqual(failed.first?.detail, loc("warning.notice.video_decode_failed"))
        XCTAssertNil(wc.window?.attachedSheet, "Show Mode raises no sheet")
    }

    /// A Video cue's Triggers tab has the fade-and-stop-others controls, and they act: the movie
    /// plays, the still is set to fade and stop the others over 0.5 s, and GO on the still stops
    /// the movie (its picture gone) while the still runs on.
    func testAVideoCuesTriggersTabFadesAndStopsTheOthers() async throws {
        try await openVideoShow()
        let inspector = wc.inspector
        click(Self.still)
        await soon { inspector.cue?.id == Self.still }
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertNotNil(inspector.fadeOthersCheck.superview, "on the tab")
        XCTAssertTrue(inspector.fadeOthersCheck.isEnabled)
        inspector.fadeOthersCheck.performClick(nil)
        await soon { InspectorEdit.fadeOthers(self.store.model!.cue(Self.still)!).enabled }
        try typeInto(inspector.fadeOthersTimeField, "0.5")
        await soon { InspectorEdit.fadeOthers(self.store.model!.cue(Self.still)!).duration == 0.5 }
        XCTAssertTrue(inspector.duckCheck.isEnabled, "duck others is offered too")

        try await perform(.startSelected, on: Self.movie)
        try await play(0.5)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"))
        try await perform(.startSelected, on: Self.still)
        try await play(0.7)
        await soon("the movie faded and stopped") { self.status(Self.movie) == nil }
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "never the cue itself")
        let shown = await shownFrame()
        XCTAssertEqual(shown, 0, "only the still is on the stage")
    }

    /// Paste Properties from a still on the side screen with a 2 s duration onto a still and a movie
    /// on Stage 1: the I/O category offers the stage, Basics the duration; both go to the side
    /// screen, the still takes 2 s, the movie keeps its file's length; one undo puts both back. A
    /// still with no duration pasted onto one with a duration makes it "until stopped", never 0.
    func testPastePropertiesCopiesAVideoCuesStageAndAStillsDuration() async throws {
        try await openVideoShow()
        await soon {
            [Self.still, Self.timedStill].allSatisfy { self.store.mediaDurations[$0]?.picture?.type == "still" }
        }
        wc.presentSheet = { _ in }
        wc.pasteDefaults = UserDefaults(suiteName: "openlab-test-\(UUID().uuidString)") ?? .standard
        let board = NSPasteboard.withUniqueName()
        wc.editor.pasteboard = board
        guard case .success = await store.send(command: .setProperty(Self.timedStill, .stage(Self.side))) else {
            return XCTFail("stage")
        }
        await soon { self.store.model?.cue(Self.timedStill)?.raw["kind"]?["stage"]?.stringValue == Self.side.raw }
        let copied = await wc.editor.copySelection(of: [Self.timedStill])
        XCTAssertTrue(copied)

        func paste(onto cues: [ModelID], _ properties: [PasteProperty]) throws {
            wc.promptPasteProperties(onto: cues)
            let sheet = try XCTUnwrap(wc.pasteSheet, "the sheet is up")
            for p in PasteProperty.allCases {
                guard let box = sheet.propertyChecks[p] else { continue }
                if (box.state == .on) != properties.contains(p) { box.performClick(nil) }
            }
            sheet.applyButton.performClick(nil)
        }
        wc.cueList.selectAsUser([Self.still, Self.movie])
        wc.promptPasteProperties(onto: [Self.still, Self.movie])
        let offered = try XCTUnwrap(wc.pasteSheet)
        XCTAssertNotNil(offered.propertyChecks[.stage], "the I/O category offers the stage")
        XCTAssertNil(offered.propertyChecks[.duration], "a movie cannot take a duration, so it is not offered")
        XCTAssertNil(offered.propertyChecks[.outputPatch], "no audio patch for Video cues")
        offered.cancelButton.performClick(nil)
        try paste(onto: [Self.still, Self.movie], [.stage])
        wc.cueList.selectAsUser([Self.still])
        wc.promptPasteProperties(onto: [Self.still])
        XCTAssertNotNil(try XCTUnwrap(wc.pasteSheet).propertyChecks[.duration], "a still's duration is offered")
        wc.pasteSheet?.cancelButton.performClick(nil)
        try paste(onto: [Self.still], [.duration])
        await soon("both on the side screen") {
            [Self.still, Self.movie].allSatisfy {
                self.store.model?.cue($0)?.raw["kind"]?["stage"]?.stringValue == Self.side.raw
            }
        }
        await soon("the still takes 2 s") { self.duration(Self.still) == 2 }
        XCTAssertEqual(duration(Self.movie), 4, "the movie keeps its file's length")
        XCTAssertEqual(store.model?.cue(Self.movie)?.raw["kind"]?["duration"], .null)
        click(Self.still)
        let io = wc.inspector.videoIO
        await soon {
            io.stagePopup.titleOfSelectedItem?.hasPrefix("Side screen (") == true
                && io.stageSizeLabel.stringValue == "1280 × 720"
        }

        // Two pastes, two undo steps.
        await wc.editor.undo()
        await wc.editor.undo()
        await soon("the undos put both back") {
            [Self.still, Self.movie].allSatisfy {
                self.store.model?.cue($0)?.raw["kind"]?["stage"]?.stringValue == Self.stage.raw
            } && self.cell(Self.still, "duration") == "00:00.00"
        }

        // "Until stopped" pastes as itself.
        let again = await wc.editor.copySelection(of: [Self.still])
        XCTAssertTrue(again)
        try paste(onto: [Self.timedStill], [.duration])
        await soon("no duration, not 0") { self.store.model?.cue(Self.timedStill)?.raw["kind"]?["duration"] == .null }
        XCTAssertEqual(cell(Self.timedStill, "duration"), "00:00.00")
    }

    /// Preset 2 toggles the video geometry box; applying it puts the copied cue's picture placement
    /// on the other Video cue in one undo step.
    func testTheVideoGeometryPresetPastesAVideoCuesPlacement() async throws {
        try await openVideoShow()
        wc.presentSheet = { _ in }
        wc.pasteDefaults = UserDefaults(suiteName: "openlab-test-\(UUID().uuidString)") ?? .standard
        wc.editor.pasteboard = NSPasteboard.withUniqueName()
        let dim = Command.setProperty(Self.long, .kindFields(["opacity": .double(0.25)]))
        guard case .success = await store.send(command: dim) else { return XCTFail("opacity") }
        await soon { self.store.model?.cue(Self.long)?.raw["kind"]?["opacity"]?.doubleValue == 0.25 }
        let copied = await wc.editor.copySelection(of: [Self.long])
        XCTAssertTrue(copied)
        wc.cueList.selectAsUser([Self.still])
        wc.promptPasteProperties(onto: [Self.still])
        let sheet = try XCTUnwrap(wc.pasteSheet)
        XCTAssertNotNil(sheet.propertyChecks[.videoGeometry], "a Video cue copied onto a Video cue offers it")
        sheet.press(preset: .videoGeometry)
        XCTAssertEqual(sheet.ticked, [.videoGeometry])
        XCTAssertEqual(sheet.categoryChecks[.geometry]?.state, .on)
        sheet.applyButton.performClick(nil)
        await soon("the still takes the placement") {
            self.store.model?.cue(Self.still)?.raw["kind"]?["opacity"]?.doubleValue == 0.25
        }
        await wc.editor.undo()
        await soon("one undo reverts it") {
            self.store.model?.cue(Self.still)?.raw["kind"]?["opacity"]?.doubleValue != 0.25
        }
    }

    /// A cue copied while on a stage that is then removed: Paste Properties does not offer that
    /// stage (pasting it would leave the targets broken), the other properties still go, and the
    /// targets keep their own stage, not broken.
    func testPastePropertiesLeavesOutAStageTheWorkspaceNoLongerHas() async throws {
        try await openVideoShow()
        wc.presentSheet = { _ in }
        wc.pasteDefaults = UserDefaults(suiteName: "openlab-test-\(UUID().uuidString)") ?? .standard
        wc.editor.pasteboard = NSPasteboard.withUniqueName()
        let copied = await wc.editor.copySelection(of: [Self.long])  // on the side screen
        XCTAssertTrue(copied)
        guard case .success = await store.send(command: .removeStage(Self.side)) else { return XCTFail("remove") }
        await soon { self.store.model?.stages.count == 1 }
        wc.cueList.selectAsUser([Self.still, Self.movie])
        wc.promptPasteProperties(onto: [Self.still, Self.movie])
        let sheet = try XCTUnwrap(wc.pasteSheet, "the sheet is up: other properties can still go")
        XCTAssertNil(sheet.propertyChecks[.stage], "a stage this workspace lacks is not offered")
        let name = try XCTUnwrap(sheet.propertyChecks[.preWait])
        if name.state != .on { name.performClick(nil) }
        sheet.applyButton.performClick(nil)
        try await play(0)
        for id in [Self.still, Self.movie] {
            XCTAssertEqual(store.model?.cue(id)?.raw["kind"]?["stage"]?.stringValue, Self.stage.raw, "\(id)")
            XCTAssertNil(status(id), "\(id) is not broken")
        }
        // And straight through the editor, as a remembered tick would send it: nothing for the stage.
        let source = try XCTUnwrap(wc.editor.clipboardCue)
        XCTAssertTrue(
            PasteProperty.commands(
                [.stage], from: source, to: [try XCTUnwrap(store.model?.cue(Self.still))],
                media: store.mediaDurations, model: store.model
            ).isEmpty)
    }

    // MARK: Flow 6: tabs and icon

    /// A Video cue's inspector has Basics, Triggers, I/O, Geometry, Time & Loops and Video FX; several selected keep
    /// I/O, the stage they share shown and set on all; the row draws the Video drawing.
    func testAVideoCueShowsBasicsTriggersIOGeometryAndTimeLoopsTabsAndItsKindIconInTheList() async throws {
        try await openVideoShow()
        click(Self.movie)
        let inspector = wc.inspector
        await soon { inspector.cue?.id == Self.movie }
        XCTAssertEqual(
            inspector.tabView.tabViewItems.compactMap { $0.identifier as? String },
            ["basics", "triggers", "io", "geometry", "timeLoops", "videoFx"])
        XCTAssertEqual(Icon.drawing(shownBy: inspector.kindIcon.image), .kindVideo)
        for id in [Self.movie, Self.still, Self.empty, Self.long] {
            XCTAssertEqual(Icon.drawing(shownBy: cueCell(id, "status")?.images[4].image), .kindVideo, "\(id)")
        }
        XCTAssertTrue(inspector.durationField.isEnabled == false, "a movie's length is its file's")

        wc.cueList.selectAsUser([Self.movie, Self.still])
        await soon { inspector.isBatch }
        XCTAssertEqual(
            inspector.tabView.tabViewItems.compactMap { $0.identifier as? String },
            ["basics", "triggers", "io", "timeLoopsBatch"])
        let v = inspector.videoIO
        XCTAssertEqual(v.stagePopup.titleOfSelectedItem?.hasPrefix("Stage 1 ("), true, "the stage both share")
        XCTAssertEqual(v.filePath.pathItems.map(\.title), [loc("inspector.mixed")])
        XCTAssertNil(v.filePath.url)
        XCTAssertFalse(v.filePath.box.isHidden)
        pickStage(try XCTUnwrap(stageMenu(v).first { $0.hasPrefix("Side screen (") }), v)
        await soon("both on the side screen") {
            [Self.movie, Self.still].allSatisfy {
                self.store.model?.cue($0)?.raw["kind"]?["stage"]?.stringValue == Self.side.raw
            }
        }
        wc.cueList.selectAsUser([Self.movie, Self.timedStill])
        await soon("stages that differ read as mixed") { v.stagePopup.titleOfSelectedItem == loc("inspector.mixed") }
    }

    // MARK: Time & Loops (#646, VID-07; QLab 5 manual p. 214)

    /// The movie's Time & Loops tab, shown.
    func timeLoopsTab() async throws -> TimeLoopsPanel {
        click(Self.movie)
        let inspector = wc.inspector
        await soon { inspector.cue?.id == Self.movie }
        let item = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "timeLoops" })
        inspector.tabView.selectTabViewItem(item)
        return inspector.timeLoops
    }

    /// The movie's kind field `key` once the engine has it.
    func movieField(_ key: String) -> JSONValue? { store.model?.cue(Self.movie)?.raw["kind"]?[key] }

    /// Flows "Rate field and Preserve pitch are on the tab" (a Video cue with no audio track) and "Video cues
    /// speed up picture and sound together": the movie's tab has the rate and keep-pitch box with its
    /// keep-last-frame box; at rate 2 its Duration cell is half the movie, its picture runs twice as fast
    /// and it ends in half the time; a still has no rate to set.
    func testVideoCuesSpeedUpPictureAndSoundTogether() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        XCTAssertEqual(panel.rateField.stringValue, "1")
        XCTAssertEqual(panel.pitchCheck.state, .off)
        XCTAssertTrue(panel.rateField.isEnabled && panel.pitchCheck.isEnabled, "a movie with no sound has a rate")
        XCTAssertFalse(panel.holdCheck.isHidden)
        try typeInto(panel.rateField, "2")
        await soon("rate 2") { PlaybackRate.of(self.movieField("rate")) == 2 }
        await soon("the Duration cell is half the movie") { self.duration(Self.movie) == 2 }
        try await go()
        try await play(1.02)
        let fast = await shownFrame()
        XCTAssertEqual(Double(fast ?? 0), 51, accuracy: 1.5, "two seconds of the movie in one")
        try await play(1.1)
        await soon("ended in half the time") { self.status(Self.movie) == nil }

        click(Self.still)
        await soon { self.wc.inspector.cue?.id == Self.still }
        XCTAssertFalse(panel.rateField.isEnabled, "a still has no rate")
        XCTAssertFalse(panel.pitchCheck.isEnabled)
    }

    /// Start and end trims → GO plays only that range, and the Duration cell shows its length.
    func testStartAndEndTrimsGOPlaysOnlyThatRangeAndTheDurationCellShowsItsLength() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        try typeInto(panel.startField, "1")
        try typeInto(panel.endField, "3")
        await soon("the Duration cell shows the range's length") { self.duration(Self.movie) == 2 }
        try await go()
        // A GO on a cue whose file is not open yet waits for it and draws nothing meanwhile (a
        // slow runner takes seconds); nothing on the stage is no frame, not frame 0.
        await soon("the picture is on the stage") { await self.shownFrame() != nil }
        let shownFirst = await shownFrame()
        let first = try XCTUnwrap(shownFirst, "a frame on the stage")
        XCTAssertEqual(Double(first), 25, accuracy: 1, "from the start trim's frame")
        try await play(1.9)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"))
        let shownLate = await shownFrame()
        let late = try XCTUnwrap(shownLate, "a frame before the end trim")
        XCTAssertEqual(Double(late), 72, accuracy: 2, "before the end trim")
        try await play(0.2)
        await soon("ended at the end trim") { self.status(Self.movie) == nil }
        let after = await shownFrame()
        XCTAssertNil(after, "the stage is black again")
    }

    // MARK: Preview (#842 V5)

    /// The Preview item of `id`'s row menu, as the operator right-clicks the row.
    private func previewMenuItem(_ id: ModelID) throws -> NSMenuItem {
        let menu = NSMenu()
        wc.cueList.prepareRowMenu(menu, row: wc.cueList.outlineView.row(forItem: wc.cueList.node(id)))
        return try XCTUnwrap(menu.items.first { $0.title == loc("cuelist.menu.preview") })
    }

    /// V5: an Image (still) cue selected → its Preview menu item, the inspector's Preview button
    /// and the shortcut are enabled; Preview shows the picture on its stage with the cue itself
    /// idle (no pre-wait, the playhead left), the button reads Stop Preview, and stopping it takes
    /// the picture away.
    func testV5PreviewIsEnabledForAnImageCueAndShowsItOnItsStageUntilStopped() async throws {
        try await openVideoShow()
        click(Self.still)
        await soon("the Time & Loops Preview button is enabled") { self.wc.inspector.timeLoops.previewButton.isEnabled }
        // The click moves the playhead too; take it only once the engine has done so.
        await soon("the click moved the playhead") { self.store.playheads.values.contains(Self.still) }
        let playheads = store.playheads
        XCTAssertEqual(wc.inspector.timeLoops.previewButton.toolTip, loc("timeLoops.preview"))
        XCTAssertTrue(try previewMenuItem(Self.still).isEnabled, "the row menu's Preview")
        let before = await shownFrame()
        XCTAssertNil(before, "nothing on the stage yet")
        await app.perform(.previewSelected).value
        await soon("the stage shows the still") { await self.shownFrame() == 0 }
        XCTAssertTrue(store.previewing.contains(Self.still))
        XCTAssertNotEqual(status(Self.still), loc("cue.state.running"), "a preview is no run")
        XCTAssertEqual(store.playheads, playheads, "the playhead stays")
        await soon("the button reads Stop Preview") {
            self.wc.inspector.timeLoops.previewButton.toolTip == loc("timeLoops.stopPreview")
        }
        wc.inspector.timeLoops.previewButton.performClick(nil)
        try await play(0.3)
        await soon("the stage is black again") {
            await self.shownFrame() == nil && !self.store.previewing.contains(Self.still)
        }
    }

    /// V5: a Video cue previews in step from its first frame, GO untouched; the preview ends on
    /// its own at the movie's end and the stage is black again.
    func testV5PreviewingAVideoCuePlaysItInStepAndEndsOnItsLength() async throws {
        try await openVideoShow()
        click(Self.movie)
        await soon("Preview is enabled") { self.wc.inspector.timeLoops.previewButton.isEnabled }
        XCTAssertTrue(try previewMenuItem(Self.movie).isEnabled)
        await app.perform(.previewSelected).value
        await soon("previewing") { self.store.previewing.contains(Self.movie) }
        try await play(1.0)
        let frame = await shownFrame()
        XCTAssertEqual(Double(frame ?? 0), 25, accuracy: 3, "a second in")
        XCTAssertNotEqual(status(Self.movie), loc("cue.state.running"), "the cue itself is not running")
        try await play(4.0)
        await soon("the preview ended on the movie's length") { !self.store.previewing.contains(Self.movie) }
        let after = await shownFrame()
        XCTAssertNil(after, "the stage is black again")
    }

    /// A play count above one, and infinite loop → the range repeats without a black frame at the
    /// seam (a Devamp cue ending the loop is the engine's test of the same name).
    func testAPlayCountAboveOneAndInfiniteLoopRepeatTheRangeWithoutABlackFrameAtTheSeam() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        try typeInto(panel.endField, "2")
        try typeInto(panel.countField, "2")
        await soon("two passes of 2 s") { self.duration(Self.movie) == 4 }
        try await go()
        try await play(1.98)
        let end = await shownFrame()
        try await play(0.04)
        let seam = await shownFrame()
        XCTAssertEqual(end, 49, "the pass's last frame")
        XCTAssertEqual(seam, 0, "then the range's first: no black frame between")
        try await play(2.1)
        await soon("ended after two passes") { self.status(Self.movie) == nil }

        // GO moved the selection on: the movie's tab again.
        _ = try await timeLoopsTab()
        panel.loopRadio.state = .on
        _ = panel.loopRadio.target?.perform(panel.loopRadio.action, with: panel.loopRadio)
        await soon("looping") { self.movieField("last_slice_play_count") == .int(0) }
        await soon("the Duration cell shows one pass") { self.duration(Self.movie) == 2 }
        click(Self.movie)
        try await go()
        try await play(9.02)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"), "it loops on")
        let looped = await shownFrame()
        XCTAssertEqual(Double(looped ?? 99), 25, accuracy: 1, "a second into its fifth pass")
        // The Duration cell counts the time gone through the passes, its bar half full for the pass under way.
        await soon("progress in the pass") { self.store.progress[Self.movie]?.position != nil }
        XCTAssertEqual(duration(Self.movie) ?? -1, 9.02, accuracy: 0.1, "time gone through the passes")
        let bar = cueCell(Self.movie, "duration")?.progress.progress?.fraction
        XCTAssertEqual(bar ?? -1, 0.51, accuracy: 0.05, "the bar shows the place in the pass")
    }

    /// "Hold at end" on → at the last frame the picture stays and the cue stays active until
    /// stopped; off → the cue ends and its picture leaves the stage.
    func testHoldAtEndOnKeepsTheLastFrameUntilStoppedAndOffEndsTheCue() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        XCTAssertFalse(panel.holdCheck.isHidden, "a Video cue has the box")
        XCTAssertEqual(panel.holdCheck.state, .off, "off for a new cue")
        panel.holdCheck.state = .on
        _ = panel.holdCheck.target?.perform(panel.holdCheck.action, with: panel.holdCheck)
        await soon("held at end") { self.movieField("hold_at_end") == .bool(true) }
        XCTAssertEqual(panel.holdCheck.state, .on)
        try await go()
        try await play(6)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"), "still active past its end")
        let held = await shownFrame()
        XCTAssertEqual(held, 99, "on its last frame")
        try await perform(.stopSelected, on: Self.movie)
        await soon("stopped") { self.status(Self.movie) == nil }
        let gone = await shownFrame()
        XCTAssertNil(gone)

        _ = try await timeLoopsTab()
        panel.holdCheck.state = .off
        _ = panel.holdCheck.target?.perform(panel.holdCheck.action, with: panel.holdCheck)
        await soon("not held") { self.movieField("hold_at_end") == .bool(false) }
        click(Self.movie)
        try await go()
        try await play(4.1)
        await soon("ended at its last frame") { self.status(Self.movie) == nil }
        let after = await shownFrame()
        XCTAssertNil(after, "its picture left the stage")
    }

    /// A looping Video cue with hold at end, devamped out of its loop and standing on its last frame:
    /// the Duration cell counts up with the time Active Cues shows, as for a held cue that never
    /// looped, and its bar is not a full pass.
    func testALoopingVideoCueDevampedAndHeldCountsUpInTheCellAndInActiveCuesAlike() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        try typeInto(panel.endField, "2")
        panel.loopRadio.state = .on
        _ = panel.loopRadio.target?.perform(panel.loopRadio.action, with: panel.loopRadio)
        panel.holdCheck.state = .on
        _ = panel.holdCheck.target?.perform(panel.holdCheck.action, with: panel.holdCheck)
        await soon("looping and held") {
            self.movieField("last_slice_play_count") == .int(0) && self.movieField("hold_at_end") == .bool(true)
        }
        let devamp: ModelID = "00000000-0000-0000-0000-0000000000d1"
        var cue = try XCTUnwrap(NewCueKind.devamp.cueJSON(id: devamp, patch: nil))
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("target", .string(Self.movie.raw))
        cue.set("kind", kind)
        let lists = try XCTUnwrap(store.model?.cueLists.first)
        let added = await store.send(command: .addCue(cue, list: lists.id, parent: nil, index: lists.cues.count))
        guard case .success = added else { return XCTFail("add the Devamp cue: \(added)") }
        await soon("the Devamp cue is in") { self.store.model?.cue(devamp) != nil }
        click(Self.movie)
        try await go()
        try await play(3)
        XCTAssertEqual(duration(Self.movie) ?? 99, 3, accuracy: 0.3, "inside the loop the cell counts the time gone")
        try await perform(.startSelected, on: devamp)
        try await play(2.5)
        let held = try XCTUnwrap(store.progress[Self.movie], "a held cue still has times")
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"), "held on its last frame")
        let first = duration(Self.movie) ?? -1
        XCTAssertEqual(first, held.elapsed, accuracy: 0.02, "the cell shows the time gone, not a frozen pass")
        XCTAssertGreaterThan(first, 3, "it counts on past the pass length")
        let activeText = CueTime.running(held.elapsed)
        let sidebar = wc.sidebar
        sidebar.loadViewIfNeeded()
        let row = ActiveCueCell()
        sidebar.fill(row, Self.movie)
        XCTAssertEqual(row.times.stringValue, activeText, "Active Cues shows the same time, the same way")
        XCTAssertEqual(cueCell(Self.movie, "duration")?.progress.progress?.fraction ?? 0, 0, "no bar for a held cue")
        try await play(1)
        XCTAssertEqual(duration(Self.movie) ?? -1, first + 1, accuracy: 0.1, "and it goes on counting")
    }

    /// A Video cue looping until devamped, on its third pass: the Duration cell and the cue's Active Cues row
    /// show the same time gone, and the bar the place in the current pass.
    func testALoopingVideoCueOnItsThirdPassShowsTheSameTimeInTheCellAndInActiveCues() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        try typeInto(panel.endField, "2")
        panel.loopRadio.state = .on
        _ = panel.loopRadio.target?.perform(panel.loopRadio.action, with: panel.loopRadio)
        await soon("looping") { self.movieField("last_slice_play_count") == .int(0) }
        click(Self.movie)
        try await go()
        try await play(4.7)
        let cell = try XCTUnwrap(duration(Self.movie), "the cell shows a time")
        XCTAssertEqual(cell, 4.7, accuracy: 0.2, "inside the third pass the cell counts the whole time gone")
        // The row the user sees in the open Active Cues tab: the same time, and the time left in the pass.
        wc.setVisible(.sidebar, true)
        wc.sidebar.tabs.selectedSegment = 1
        wc.sidebar.tabs.performClick(nil)
        await soon("the cue has its Active Cues row") { self.wc.sidebar.activeCues.contains(Self.movie) }
        let index = try XCTUnwrap(wc.sidebar.activeCues.firstIndex(of: Self.movie))
        let row = try XCTUnwrap(
            wc.sidebar.activeTable.view(atColumn: 0, row: index, makeIfNecessary: true) as? ActiveCueCell)
        XCTAssertTrue(
            row.times.stringValue.hasPrefix(CueTime.running(cell)), "Active Cues: \(row.times.stringValue) vs \(cell)")
        XCTAssertTrue(row.times.stringValue.contains("  -"), "and the time left in the pass: \(row.times.stringValue)")
        XCTAssertEqual(
            row.bar.doubleValue, cell.truncatingRemainder(dividingBy: 2) / 2, accuracy: 0.01,
            "and a bar for how far through the 2 s pass it is")
    }

    /// A real click in the Video cue's timeline, as the operator makes it: a press and release on the
    /// waveform at file time `t`, through what the window has under the pointer.
    func clickTimeline(at t: Double, _ panel: TimeLoopsPanel) {
        let wave = panel.waveform
        let x = wave.scale.x(t)
        let point = wave.convert(NSPoint(x: x, y: WaveformView.rulerHeight + 30), to: nil)
        func event(_ type: NSEvent.EventType) -> NSEvent {
            NSEvent.mouseEvent(
                with: type, location: point, modifierFlags: [], timestamp: 0,
                windowNumber: wc.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
        }
        guard let content = wc.window?.contentView,
            let target = content.hitTest(content.convert(event(.leftMouseDown).locationInWindow, from: nil))
        else { return XCTFail("nothing under the pointer") }
        XCTAssertTrue(target === wave, "the press lands on the timeline, not on \(target)")
        target.mouseDown(with: event(.leftMouseDown))
        wave.mouseUp(with: event(.leftMouseUp))
    }

    /// A click in an idle movie's timeline loads it there (the row says loaded, the line is where it
    /// was clicked) and GO starts on that frame; the same click on a playing or paused one moves it, and
    /// a paused one stays paused with its picture on the frame there until resumed.
    func testClickingTheTimelineLoadsAnIdleMovieThereAndMovesAPlayingOrPausedOne() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        await soon("the file's length") { panel.waveform.duration == 4 }
        clickTimeline(at: 2, panel)
        XCTAssertEqual(panel.waveform.insertion ?? -1, 2, accuracy: 0.05, "the line is where the click was")
        await soon("loaded") { self.status(Self.movie) == loc("cue.state.loaded") }
        await soon("it is the playhead") { self.store.engineHeads[self.wc.cueList.listID!] == Self.movie }
        try await go()
        try await play(0.5)
        await soon { self.status(Self.movie) == loc("cue.state.running") }
        expectRowTime(Self.movie, 2.5, "GO started from the click")
        let first = await shownFrame()
        XCTAssertEqual(Double(first ?? 0), 62, accuracy: 3, "the picture is on the frame there")
        // Playing: a click elsewhere jumps without a stop.
        _ = try await timeLoopsTab()
        clickTimeline(at: 1, panel)
        await sync()
        try await play(0.5)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"), "no stop")
        expectRowTime(Self.movie, 1.5, "it counts on from the click")
        // Paused: a click moves the play line and the picture; resume plays on from there.
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("paused") { self.status(Self.movie) == loc("cue.state.paused") }
        clickTimeline(at: 3, panel)
        await sync()
        try await play(0.5)
        XCTAssertEqual(status(Self.movie), loc("cue.state.paused"), "it stays paused")
        expectRowTime(Self.movie, 3, "the row shows the clicked time")
        let held = await shownFrame()
        XCTAssertEqual(Double(held ?? 0), 75, accuracy: 3, "the picture is held on the frame there")
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("resumed") { self.status(Self.movie) == loc("cue.state.running") }
        try await play(0.4)
        expectRowTime(Self.movie, 3.4, "it plays on from the click")
    }

    /// The timeline shows one position after a click: the click's line while the cue stands there
    /// (loaded or paused at it), then only the play line once it plays on, nothing once it has ended,
    /// and only the line where a Load cue loads it after that.
    func testAfterAClickTheTimelineShowsOneLineWhereTheCueIs() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        let wave = panel.waveform
        await soon("the file's length") { wave.duration == 4 }
        clickTimeline(at: 2, panel)
        await soon("loaded") { self.status(Self.movie) == loc("cue.state.loaded") }
        try await play(0.2)
        XCTAssertEqual(wave.insertion ?? -1, 2, accuracy: 0.05, "loaded where clicked: the click's line")
        XCTAssertNil(wave.playhead, "and no second line")
        try await go()
        try await play(0.5)
        // GO moved the selection on: back to the movie, as the operator would.
        _ = try await timeLoopsTab()
        try await play(0.1)
        XCTAssertNil(wave.insertion, "playing on: the click's line is gone")
        XCTAssertEqual(wave.playhead ?? -1, 2.6, accuracy: 0.1, "the play line is where it plays")
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("paused") { self.status(Self.movie) == loc("cue.state.paused") }
        _ = try await timeLoopsTab()
        clickTimeline(at: 3, panel)
        await sync()
        try await play(0.3)
        XCTAssertEqual(wave.insertion ?? -1, 3, accuracy: 0.05, "paused at the click: its line")
        XCTAssertEqual(wave.playhead ?? -1, 3, accuracy: 0.05, "the play line drawn over it: one position")
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("resumed") { self.status(Self.movie) == loc("cue.state.running") }
        try await play(0.4)
        XCTAssertNil(wave.insertion, "resumed: the click's line is gone")
        XCTAssertEqual(wave.playhead ?? -1, 3.4, accuracy: 0.1)
        try await play(1)
        await soon("ended") { self.status(Self.movie) != loc("cue.state.running") }
        XCTAssertNil(wave.insertion)
        XCTAssertNil(wave.playhead, "ended: no line")
        // Loaded by a click, then loaded elsewhere by a Load cue: only the Load cue's line.
        clickTimeline(at: 3.5, panel)
        await soon("loaded") { self.status(Self.movie) == loc("cue.state.loaded") }
        let load: ModelID = "00000000-0000-0000-0000-0000000000d3"
        var cue = try XCTUnwrap(NewCueKind.load.cueJSON(id: load, patch: nil))
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("target", .string(Self.movie.raw))
        kind.set("load_to_time", .double(1))
        cue.set("kind", kind)
        let lists = try XCTUnwrap(store.model?.cueLists.first)
        let added = await store.send(command: .addCue(cue, list: lists.id, parent: nil, index: lists.cues.count))
        guard case .success = added else { return XCTFail("add the Load cue: \(added)") }
        await soon("the Load cue is in") { self.store.model?.cue(load) != nil }
        try await perform(.startSelected, on: load)
        try await play(0.1)
        XCTAssertEqual(wc.inspector.cue?.id, Self.movie, "the movie is still the one shown")
        await soon("the line is at the Load cue's time") { abs((wave.playhead ?? -1) - 1) < 0.05 }
        XCTAssertNil(wave.insertion, "the click's line at 3.5 s is gone")
    }

    /// A Load cue loads the movie to a time: the timeline shows the position line there (past a start
    /// trim, in the file's time), the cue is loaded, and GO plays on from that frame.
    func testAMovieLoadedToATimeByALoadCueShowsTheLineThere() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        try typeInto(panel.startField, "1")
        await soon("trimmed") { self.duration(Self.movie) == 3 }
        let load: ModelID = "00000000-0000-0000-0000-0000000000d2"
        var cue = try XCTUnwrap(NewCueKind.load.cueJSON(id: load, patch: nil))
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("target", .string(Self.movie.raw))
        kind.set("load_to_time", .double(1.5))
        cue.set("kind", kind)
        let lists = try XCTUnwrap(store.model?.cueLists.first)
        let added = await store.send(command: .addCue(cue, list: lists.id, parent: nil, index: lists.cues.count))
        guard case .success = added else { return XCTFail("add the Load cue: \(added)") }
        await soon("the Load cue is in") { self.store.model?.cue(load) != nil }
        click(Self.movie)
        await soon { self.wc.inspector.cue?.id == Self.movie }
        XCTAssertNil(panel.waveform.playhead, "nothing is loaded yet")
        try await perform(.startSelected, on: load)
        await soon("loaded") { self.status(Self.movie) == loc("cue.state.loaded") }
        await soon("the line is at the loaded time") { abs((panel.waveform.playhead ?? -1) - 2.5) < 0.05 }
        try await perform(.startSelected, on: Self.movie)
        await soon { self.status(Self.movie) == loc("cue.state.running") }
        let first = await shownFrame()
        XCTAssertEqual(Double(first ?? 0), 62, accuracy: 2, "GO plays from the loaded frame")
    }

    /// Integrated fade in and out → opacity and sound follow the fade lengths: the box sets both
    /// fades, the tab draws them over the timeline, and halfway into the fade in the picture is
    /// half faded and the sound at half its level.
    func testIntegratedFadeInAndOutOpacityAndSoundFollowTheFadeLengths() async throws {
        try await openSoundShow()
        let panel = try await timeLoopsTab()
        panel.fadeCheck.state = .on
        _ = panel.fadeCheck.target?.perform(panel.fadeCheck.action, with: panel.fadeCheck)
        await soon("fades on") { (self.movieField("fade_in")?["duration"]?.doubleValue ?? 0) > 0 }
        let fadeIn = try XCTUnwrap(movieField("fade_in")?["duration"]?.doubleValue)
        XCTAssertTrue(panel.waveform.fadesShown, "drawn on the timeline")
        XCTAssertEqual(fadeIn, 1)
        // A Video cue's fades have no shape of their own: Linear only, no lock, no points on the line.
        XCTAssertEqual(panel.fadeCurvePopup.itemTitles, [loc("fade.curve.linear")])
        XCTAssertFalse(panel.waveform.fadePointsEditable)
        // The Levels tab's meter reads the sound; the test track's first channel is as loud half
        // a second into every second of the file.
        try await show(Self.movie, tab: "levels")
        func soundNow() async throws -> Double {
            store.meters.reset()
            try await play(0.1)
            store.meters.tick(0)
            return Double(store.meters.level(.cue(Self.movie), channel: 0))
        }
        try await perform(.startSelected, on: Self.movie)
        try await play(fadeIn / 2 - 0.1)
        let halfSound = try await soundNow()
        let half = try await red()
        try await play(1.9)
        let fullSound = try await soundNow()
        let full = try await red()
        XCTAssertGreaterThan(full, 200, "between the fades")
        XCTAssertEqual(Double(half) / Double(full), 0.5, accuracy: 0.08, "halfway into the fade in")
        XCTAssertGreaterThan(fullSound, 0.2, "the sound between the fades")
        XCTAssertEqual(halfSound / fullSound, 0.5, accuracy: 0.12, "the sound halfway into the fade in")
        // Halfway into the fade out, both again.
        try await play(0.9)
        let outSound = try await soundNow()
        let out = try await red()
        XCTAssertEqual(Double(out) / Double(full), 0.5, accuracy: 0.1, "halfway into the fade out")
        XCTAssertEqual(outSound / fullSound, 0.5, accuracy: 0.12, "the sound halfway into the fade out")
    }

    /// The red the stage shows in the test card's top-left quadrant.
    func red() async throws -> UInt8 {
        guard
            case .success(let ok) = await store.client.send({
                .request(id: $0, .stageProbe(stage: Self.stage, points: [[0.25, 0.4]]))
            }),
            case .stageProbe(_, let colours)? = ok.data
        else { throw XCTSkip("no probe answer") }
        return try XCTUnwrap(colours.first?.first)
    }

    /// The tab's timeline: a movie with no sound draws the time ruler alone (no waveform asked
    /// for, no "reading" message, presses work at once); the playhead line follows playback inside
    /// a loop (the file position, not the time since GO).
    func testTheTimelineShowsARulerForAFileWithoutSoundAndThePlayheadFollowsPlaybackInsideALoop() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        await soon("the file's length") { panel.waveform.duration == 4 }
        XCTAssertTrue(panel.silent, "no sound to draw")
        XCTAssertFalse(panel.waveform.isReading, "nothing is being read")
        XCTAssertNil(panel.waveform.peaks)
        try typeInto(panel.startField, "1")
        try typeInto(panel.endField, "3")
        panel.loopRadio.state = .on
        _ = panel.loopRadio.target?.perform(panel.loopRadio.action, with: panel.loopRadio)
        await soon("looping") { self.movieField("last_slice_play_count") == .int(0) }
        click(Self.movie)
        try await go()
        try await play(3.5)
        // GO moved the selection on: the movie shown again.
        _ = try await timeLoopsTab()
        await soon("the playhead is in the second pass") {
            abs((panel.waveform.playhead ?? 0) - 2.5) < 0.1
        }
        // A still has no timeline: said so; its trims are off and only its fades are typed.
        click(Self.still)
        await soon("the still shown") { panel.waveform.message == loc("timeLoops.still") }
        XCTAssertFalse(panel.waveform.showsRuler, "no times marked over the still's message")
        XCTAssertFalse(panel.startField.isEnabled)
        XCTAssertFalse(panel.holdCheck.isEnabled)
        XCTAssertTrue(panel.fadeInField.isEnabled)
        XCTAssertTrue(panel.fadeOutField.isEnabled)
        try typeInto(panel.fadeInField, "1")
        await soon("the still's fade in is kept") {
            self.store.model?.cue(Self.still)?.raw["kind"]?["fade_in"]?["duration"]?.doubleValue == 1
        }
        XCTAssertEqual(panel.fadeInField.stringValue, "00:01.000")
        // The curve pop-up has its built-in fades label beside it, as a movie's has.
        XCTAssertFalse(panel.fadeCheck.isHiddenOrHasHiddenAncestor, "the fades box is drawn")
        XCTAssertTrue(panel.fadeCheck.isEnabled)
        XCTAssertEqual(panel.fadeCheck.title, loc("timeLoops.fades"))
        XCTAssertEqual(panel.fadeCheck.state, .on)
        XCTAssertTrue(panel.fadeCurvePopup.isEnabled)
    }

    /// Load to time inside the range → GO starts on that frame (counted from the start trim).
    func testLoadToTimeInsideTheRangeGOStartsOnThatFrame() async throws {
        try await openVideoShow()
        let panel = try await timeLoopsTab()
        try typeInto(panel.startField, "1")
        try typeInto(panel.endField, "3")
        await soon { self.duration(Self.movie) == 2 }
        try await perform(.loadSelected, on: Self.movie)
        XCTAssertNil(wc.applyLoadTime("0.5", to: Self.movie))
        await sync()
        try await play(0)
        await soon("loaded") { self.status(Self.movie) == loc("cue.state.loaded") }
        try await perform(.startSelected, on: Self.movie)
        await soon { self.status(Self.movie) == loc("cue.state.running") }
        let first = await shownFrame()
        XCTAssertEqual(Double(first ?? 0), 37, accuracy: 1, "1.5 s into the file")
    }
}

// MARK: Output routes, stages and regions while cues play (#813)

extension VideoCueTests {
    /// The test card frame `display` shows in its middle (nil: none).
    func frameOn(_ display: String) async -> UInt16? {
        guard case .success(let ok) = await engine.request(.displayProbe(display: display, points: [[0.5, 0.5]])),
            case .stageProbe(let frame, _)? = ok.data
        else { return nil }
        return frame
    }

    /// The workspace's settings window, open with its Video pages read.
    func videoSettings() async -> WorkspaceSettingsWindowController {
        let sc = wc.settingsWindow
        await sc.present().value
        return sc
    }

    /// Picks `title` from `popup` (a pull-down's item too), as the operator's choice in its menu.
    func choose(_ title: String, in popup: NSPopUpButton, line: UInt = #line) {
        guard let item = popup.menu?.items.first(where: { $0.title == title && !$0.isSeparatorItem }) else {
            return XCTFail("no item \"\(title)\" in \(popup.itemTitles)", line: line)
        }
        popup.select(item)
        _ = popup.sendAction(popup.action, to: popup.target)
    }

    /// Waits for every edit the Video pages and the stage editor sent, and their redraws.
    func settledVideo(
        _ sc: WorkspaceSettingsWindowController, _ why: String = "the Video pages caught up", line: UInt = #line,
        _ ok: @escaping @MainActor () -> Bool
    ) async {
        await soon(why, line: line) {
            await sc.videoPane.pending?.value
            await sc.videoRoutingPane.pending?.value
            await sc.stageEditor?.editing?.value
            await sc.videoPane.refresh()
            sc.stageEditor?.render()
            return ok()
        }
    }

    /// #813 S3: Side screen used by two idle Video cues → removed with its row's button: it goes,
    /// and both cues show broken, the reason naming the missing stage. Undo brings it back with its
    /// region on its route, and the cues are no longer broken. With one of them playing the removal
    /// is refused: the page names the stage and the cue, and nothing changes.
    func testS3RemovingAStageBreaksItsIdleCuesNamingItAndUndoMendsThemAndAPlayingCueRefusesIt() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        guard case .success = await store.send(command: .setProperty(Self.still, .stage(Self.side))) else {
            return XCTFail("the still on the side screen")
        }
        _ = await store.setStageDisplay(Self.side, display: "V2")
        let sc = await videoSettings()
        let pane = sc.videoPane
        await settledVideo(sc) { pane.removeButtons.count == 2 && pane.deviceCells.last?.stringValue == "Virtual V2" }
        await soon("both cues on the side screen play") {
            self.status(Self.still) == nil && self.status(Self.long) == nil
        }
        pane.presentAlert = { _ in .alertSecondButtonReturn }  // Delete, if it asks
        pane.removeButtons[1].performClick(nil)
        await settledVideo(sc) { pane.shown?.count == 1 }
        let reason = String(
            format: loc("problem.stage_missing").replacingOccurrences(of: "{stage}", with: "%@"), "Side screen")
        await soon("both cues broken") {
            self.status(Self.still) == loc("cue.state.broken") && self.status(Self.long) == loc("cue.state.broken")
        }
        for cue in [Self.still, Self.long] {
            XCTAssertTrue(brokenTip(cue)?.contains(reason) == true, "\(brokenTip(cue) ?? "")")
        }
        _ = await store.undo()
        await settledVideo(sc) { pane.shown?.count == 2 }
        XCTAssertEqual(pane.deviceCells.last?.stringValue, "Virtual V2", "back with its region on its route")
        await soon("no longer broken") { self.status(Self.still) == nil && self.status(Self.long) == nil }
        // One of them playing: refused, named, nothing changed.
        click(Self.still)
        try await go()
        try await play(0.3)
        XCTAssertEqual(status(Self.still), loc("cue.state.running"))
        pane.presentAlert = { _ in .alertSecondButtonReturn }  // Delete, if it asks
        pane.removeButtons[1].performClick(nil)
        await soon("the engine's reason is shown") {
            await pane.pending?.value
            return !pane.messageLabel.stringValue.isEmpty
        }
        XCTAssertEqual(pane.messageLabel.stringValue, String(format: loc("settings.video.inUse"), "Side screen", "2"))
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 1", "Side screen"])
        XCTAssertEqual(status(Self.still), loc("cue.state.running"))
        let shown = await frameOn("V2")
        XCTAssertEqual(shown, 0, "the picture stays up")
    }

    /// #813 M1: Show Mode, a Video cue playing → Workspace Settings > Video: another display chosen
    /// for Output 1, a route added and a region's route changed each take effect at once (the
    /// picture moves, the cue keeps running); Show Mode stays on, with no alert or sheet. Removing
    /// the stage the cue plays on is refused as in S3.
    func testM1InShowModeRouteAndRegionEditsMoveThePictureAndAPlayingStageIsNotRemoved() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        click(Self.still)
        try await go()
        try await play(0.3)
        var onV1 = await frameOn("V1")
        XCTAssertEqual(onV1, 0, "the still on V1")
        wc.setShowMode(true)
        await soon("Show Mode") { self.store.showMode }
        var alerts: [String] = []
        wc.editor.notify = { alerts.append($0) }
        let sc = await videoSettings()
        let routing = sc.videoRoutingPane
        await settledVideo(sc) { routing.displayPopups.count == 2 }
        // Output 1 to V2: the picture moves.
        choose("Virtual V2 (1280 × 720)", in: routing.displayPopups[0])
        await settledVideo(sc) { routing.shown?.first?.display == "V2" }
        await soon("the picture on V2") { await self.frameOn("V2") == 0 }
        onV1 = await frameOn("V1")
        XCTAssertNil(onV1, "V1 freed")
        // A route added on V1.
        choose("   Virtual V1 (1920 × 1080)", in: routing.addPopup)
        await settledVideo(sc) { routing.shown?.count == 3 && routing.shown?.last?.display == "V1" }
        XCTAssertEqual(routing.nameFields.last?.stringValue, "Output 3")
        // Stage 1's region to the new route: the picture moves to V1.
        let editor = sc.openStageEditor(Self.stage)
        choose("Output 3 (Virtual V1)", in: editor.regionRoutePopups[0])
        await settledVideo(sc) { editor.regionRoutePopups[0].titleOfSelectedItem == "Output 3 (Virtual V1)" }
        await soon("the picture on V1") { await self.frameOn("V1") == 0 }
        let onV2 = await frameOn("V2")
        XCTAssertNil(onV2, "V2 freed")
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "the cue keeps running")
        XCTAssertTrue(store.showMode, "Show Mode stays on")
        XCTAssertNil(sc.window?.attachedSheet)
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertEqual(alerts, [])
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        // Removing the stage the cue plays on: refused, as in Edit Mode.
        let pane = sc.videoPane
        pane.presentAlert = { _ in .alertSecondButtonReturn }  // Delete, if it asks
        pane.removeButtons[0].performClick(nil)
        await soon("the engine's reason is shown") {
            await pane.pending?.value
            return !pane.messageLabel.stringValue.isEmpty
        }
        XCTAssertEqual(pane.messageLabel.stringValue, String(format: loc("settings.video.inUse"), "Stage 1", "2"))
        XCTAssertEqual(store.model?.stages.count, 2)
        XCTAssertTrue(store.showMode)
        XCTAssertNil(sc.window?.attachedSheet)
    }

    /// #813 U1: routes and regions edited one after another (add, rename, resize, rotate, scaling,
    /// reorder, region size, position and route, remove) → each is one undo step named in the Edit
    /// menu, and Redo applies it again. Undo during a cue moves the picture at once without
    /// restarting the cue. A route's display choice is never an undo step.
    func testU1EachRouteAndRegionEditIsOneNamedUndoStepAndUndoMovesThePictureWithoutRestartingTheCue()
        async throws
    {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        _ = await store.setStageDisplay(Self.side, display: "V2")
        click(Self.still)
        try await go()
        try await play(0.3)
        let sc = await videoSettings()
        app.keyWindow = { sc.window }
        let delegate = AppDelegate()
        delegate.appController = app
        let edit = try XCTUnwrap(MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.edit") })
        let undoItem = try XCTUnwrap(edit.items.first { $0.action == #selector(AppDelegate.undoEdit(_:)) })
        let redoItem = try XCTUnwrap(edit.items.first { $0.action == #selector(AppDelegate.redoEdit(_:)) })
        func menuTitles() -> [String] {
            _ = delegate.validateMenuItem(undoItem)
            _ = delegate.validateMenuItem(redoItem)
            return [undoItem.title, redoItem.title]
        }
        func named(_ step: String) -> String { String(format: loc("menu.edit.undoNamed"), loc("undo.step.\(step)")) }
        func redoNamed(_ step: String) -> String {
            String(format: loc("menu.edit.redoNamed"), loc("undo.step.\(step)"))
        }
        let routing = sc.videoRoutingPane
        await settledVideo(sc) { routing.nameFields.count == 2 }
        var steps: [String] = []
        func expectStep(_ step: String, line: UInt = #line) async {
            await soon("the Edit menu names \(step)", line: line) {
                await self.sync()
                return menuTitles()[0] == named(step)
            }
            steps.append(step)
        }
        choose(loc("settings.video.addRouteNone"), in: routing.addPopup)
        await expectStep("add_route")
        await settledVideo(sc) { routing.nameFields.count == 3 }
        routing.nameFields[2].stringValue = "Cyc"
        routing.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: routing.nameFields[2]))
        await expectStep("rename_route")
        await settledVideo(sc) { routing.shown?.last?.name == "Cyc" }
        func editRoute(_ change: (RouteEditorController) -> Void) async throws {
            routing.editButtons[2].performClick(nil)
            let editor = try XCTUnwrap(sc.routeEditor)
            change(editor)
            editor.okButton.performClick(nil)
            await editor.saving?.value
        }
        try await editRoute { $0.widthField.stringValue = "1280" }
        await expectStep("resize_route")
        try await editRoute { $0.rotationPopup.selectItem(withTitle: "90°") }
        await expectStep("rotate_route")
        try await editRoute { $0.scalingPopup.selectItem(withTitle: loc("settings.video.scaling.stretch")) }
        await expectStep("route_scaling")
        routing.move(from: 2, toGap: 0)
        await expectStep("move_route")
        // The display choice is no step: the menu still names the reorder.
        await settledVideo(sc) { routing.shown?.first?.name == "Cyc" }
        choose("Virtual V2 (1280 × 720)", in: routing.displayPopups[0])
        await settledVideo(sc) { routing.shown?.first?.display == "V2" }
        XCTAssertEqual(menuTitles()[0], named("move_route"), "a display choice is not an undo step")
        let editor = sc.openStageEditor(Self.stage)
        app.keyWindow = { editor.window }
        choose("On Output 1 (Virtual V1)", in: editor.newRegionPopup)
        await expectStep("add_region")
        await settledVideo(sc) { editor.regionChips.count == 2 }
        editor.regionWidthField.stringValue = "960"
        editor.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: editor.regionWidthField))
        await expectStep("resize_region")
        await settledVideo(sc) { editor.regions.last?.bounds.width == 960 }
        editor.lowerLeftXField.stringValue = "0"
        editor.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: editor.lowerLeftXField))
        await expectStep("move_region")
        // Region A to the side screen's route (on V2): the picture moves there.
        choose("Output 2 (Virtual V2)", in: editor.regionRoutePopups[0])
        await expectStep("region_route")
        await soon("the picture on V2") { await self.frameOn("V2") == 0 }
        editor.regionRemoveButtons[1].performClick(nil)
        await expectStep("remove_region")
        // Undone one by one: each names itself for redo; the region route's undo takes the
        // picture off V2 at once and the new region's puts the whole card back on V1, the cue
        // running on.
        for step in steps.reversed() {
            _ = await store.undo()
            await soon("undone: redo names \(step)") {
                await self.sync()
                return menuTitles()[1] == redoNamed(step)
            }
            if step == "region_route" {
                await soon("the picture leaves V2") { await self.frameOn("V2") == nil }
            }
            if step == "add_region" {
                await soon("the whole card back on V1") { await self.frameOn("V1") == 0 }
            }
            XCTAssertEqual(status(Self.still), loc("cue.state.running"), "\(step): the cue runs on")
        }
        XCTAssertEqual(menuTitles(), [loc("menu.edit.undo"), redoNamed("add_route")], "nothing left to undo")
        _ = await store.redo()
        await soon("redone") {
            await self.sync()
            return menuTitles() == [named("add_route"), redoNamed("rename_route")]
        }
        XCTAssertEqual(status(Self.still), loc("cue.state.running"))
    }
}

// MARK: Output route guides while cues play (#821)

extension VideoCueTests {
    /// Output 1's default guide colour.
    static let guideColour: [UInt8] = [0x00, 0xc8, 0xff, 255]
    /// The top of the outline on a route filling its display.
    static let outlineTop: [[Double]] = [[0.3, 0.001]]

    /// What `display` shows at `points`.
    func colours(_ display: String, _ points: [[Double]]) async -> [[UInt8]] {
        guard case .success(let ok) = await engine.request(.displayProbe(display: display, points: points)),
            case .stageProbe(_, let colours)? = ok.data
        else { return [] }
        return colours
    }

    /// Clicks Output 1's guides box on Output Routing, as the operator does, and waits for the
    /// row to show it.
    func clickOutput1Guides(_ sc: WorkspaceSettingsWindowController, line: UInt = #line) async {
        let routing = sc.videoRoutingPane
        let want = routing.guideChecks[0].state != .on
        routing.guideChecks[0].performClick(nil)
        await settledVideo(sc, "the box drawn", line: line) {
            routing.shown?.first?.guides == want && routing.guideChecks[0].state == (want ? .on : .off)
        }
    }

    /// #821 GD5: Stage 1 keeping black after a still played and stopped (V1 black) → Output 1's
    /// guides box ticked: the guides are drawn over the black, the rest of V1 still black;
    /// unticked: plain black, the route shown throughout (no window down, so no desktop between).
    func testGD5GuidesDrawOverAStagesKeptBlackAndLeaveItBlack() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        _ = await store.send(
            command: .setStage(Self.stage, .object(["type": .string("keep_black"), "value": .bool(true)])))
        click(Self.still)
        try await go()
        await soon("the still on V1") { await self.frameOn("V1") == 0 }
        try await perform(.stopSelected, on: Self.still)
        await soon("stopped, V1 black") {
            try? await self.play(0.5)
            let middle = await self.colours("V1", [[0.5, 0.5]])
            return self.status(Self.still) == nil && middle == [[0, 0, 0, 255]]
        }
        let sc = await videoSettings()
        await settledVideo(sc) { sc.videoRoutingPane.guideChecks.count == 2 }
        let probe: [[Double]] = Self.outlineTop + [[0.5, 0.5], [0.3, 0.75]]
        await clickOutput1Guides(sc)
        await soon("guides over the black") {
            await self.colours("V1", probe) == [Self.guideColour, Self.guideColour, [0, 0, 0, 255]]
        }
        await clickOutput1Guides(sc)
        await soon("plain black again") {
            await self.colours("V1", probe) == Array(repeating: [0, 0, 0, 255], count: 3)
        }
        await sc.videoRoutingPane.refresh()
        XCTAssertEqual(store.videoOutputs.route(Self.stage)?.state?.state, "shown", "the black stayed up")
    }

    /// #821 GD6: the movie playing on Stage 1 → guides ticked: drawn over the picture, which plays
    /// on (its row and its frame count on, no restart); paused, the guides stay; unticked, the
    /// plain picture is left where it is; stopped with the guides on, the picture goes and the
    /// guides stay until unticked.
    func testGD6GuidesDrawOverAPlayingPictureWhichPlaysOnUnderThem() async throws {
        try await openVideoShow()
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        click(Self.movie)
        try await go()
        try await play(1)
        let sc = await videoSettings()
        await settledVideo(sc) { sc.videoRoutingPane.guideChecks.count == 2 }
        await clickOutput1Guides(sc)
        await soon("guides over the picture") { await self.colours("V1", Self.outlineTop) == [Self.guideColour] }
        let under = await shownFrame()
        XCTAssertEqual(Double(under ?? 0), 25, accuracy: 3, "the picture under them, a second in")
        try await play(0.5)
        expectRowTime(Self.movie, 1.5, "the row counts on")
        let later = await shownFrame()
        XCTAssertEqual(Double(later ?? 0), 37, accuracy: 3, "the picture played on, not restarted")
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("paused") { self.status(Self.movie) == loc("cue.state.paused") }
        let held = await shownFrame()
        try await play(0.5)
        let stillHeld = await shownFrame()
        XCTAssertEqual(stillHeld, held, "held")
        let top = await colours("V1", Self.outlineTop)
        XCTAssertEqual(top, [Self.guideColour], "the guides stay while paused")
        await clickOutput1Guides(sc)
        await soon("the plain picture") { await self.colours("V1", Self.outlineTop) != [Self.guideColour] }
        let plain = await shownFrame()
        XCTAssertEqual(plain, held, "where it was")
        try await perform(.pauseResumeSelected, on: Self.movie)
        await soon("resumed") { self.status(Self.movie) == loc("cue.state.running") }
        await clickOutput1Guides(sc)
        try await perform(.stopSelected, on: Self.movie)
        await soon("stopped") { self.status(Self.movie) == nil }
        await soon("the picture gone, the guides stay") {
            await self.colours("V1", Self.outlineTop + [[0.75, 0.75]]) == [Self.guideColour, [0, 0, 0, 255]]
        }
        await clickOutput1Guides(sc)
        await soon("cleared") { await self.colours("V1", Self.outlineTop) == [[0, 0, 0, 255]] }
    }

    /// #821 GD14: in Show Mode with the movie playing on Output 1 → Workspace Settings' guides box
    /// ticked, a colour picked, then unticked: each applies at once as in Edit Mode, the cue runs
    /// on, Show Mode stays, no sheet or alert. A GO while the guides show starts the next cue and
    /// the guides stay.
    func testGD14InShowModeGuidesShowChangeColourAndGoWhileTheCueAndGOCarryOn() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        wc.setShowMode(true)
        await soon("Show Mode") { self.store.showMode }
        var alerts: [String] = []
        wc.editor.notify = { alerts.append($0) }
        click(Self.movie)
        try await go()
        try await play(1)
        let sc = await videoSettings()
        addTeardownBlock { @MainActor in NSColorPanel.shared.close() }
        let routing = sc.videoRoutingPane
        await settledVideo(sc) { routing.guideChecks.count == 2 }
        await clickOutput1Guides(sc)
        await soon("guides up") { await self.colours("V1", Self.outlineTop) == [Self.guideColour] }
        // A colour from the swatch, through the colour panel.
        routing.guideSwatches[0].performClick(nil)
        let panel = NSColorPanel.shared
        panel.color = NSColor(srgbRed: 1, green: 130 / 255, blue: 0, alpha: 1)
        routing.guideColourPicked(panel)
        await settledVideo(sc) { routing.shown?.first?.guideColour == "#ff8200" }
        await soon("redrawn in it") { await self.colours("V1", Self.outlineTop) == [[0xff, 0x82, 0x00, 255]] }
        // GO with the guides up: the still (next) starts, the guides stay.
        try await go()
        await soon("the next cue runs") { self.status(Self.still) == loc("cue.state.running") }
        await soon("the guides stay") { await self.colours("V1", Self.outlineTop) == [[0xff, 0x82, 0x00, 255]] }
        await clickOutput1Guides(sc)
        await soon("gone") { await self.colours("V1", Self.outlineTop) != [[0xff, 0x82, 0x00, 255]] }
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"), "the movie runs on")
        XCTAssertTrue(store.showMode, "Show Mode stays on")
        XCTAssertNil(sc.window?.attachedSheet)
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertEqual(alerts, [])
        XCTAssertEqual(routing.messageLabel.stringValue, "")
    }
}

// MARK: #860: the Video settings with Video cues, one test per flow

extension VideoCueTests {
    /// The movie's I/O tab, shown.
    func movieIO() async throws -> VideoIOControls {
        click(Self.movie)
        let inspector = wc.inspector
        await soon("the inspector shows the movie") { inspector.cue?.id == Self.movie }
        let io = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "io" })
        inspector.tabView.selectTabViewItem(io)
        return inspector.videoIO
    }

    /// The stage pop-up's menu as titles, a separator as "-".
    func stageMenu(_ v: VideoIOControls) -> [String] {
        (v.stagePopup.menu?.items ?? []).map { $0.isSeparatorItem ? "-" : $0.title }
    }

    /// Picks the stage pop-up's item titled `title`, as the operator's choice in its menu.
    func pickStage(_ title: String, _ v: VideoIOControls, line: UInt = #line) {
        guard let i = v.stagePopup.menu?.items.firstIndex(where: { $0.title == title }) else {
            return XCTFail("no \"\(title)\" in \(stageMenu(v))", line: line)
        }
        v.stagePopup.selectItem(at: i)
        _ = v.stagePopup.sendAction(v.stagePopup.action, to: v.stagePopup.target)
    }

    /// The stage the movie is on.
    var movieStage: String? { store.model?.cue(Self.movie)?.raw["kind"]?["stage"]?.stringValue }

    /// A3: three stages → row 3 dragged by its handle above row 1: the rows reorder at once and the
    /// cue's stage pop-up lists the new order; one undo puts it back, redo moves it again.
    func testVideoOutputsDragReordersStagesOneUndo() async throws {
        try await openVideoShow()
        let sc = await videoSettings()
        let pane = sc.videoPane
        choose(loc("settings.video.addEmpty"), in: pane.addPopup)
        await settledVideo(sc) { pane.shown?.count == 3 }
        sc.stageEditor?.close()
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        let window = try XCTUnwrap(sc.window)
        window.contentView?.layoutSubtreeIfNeeded()
        let handle = pane.handles[2]
        let from = handle.convert(NSPoint(x: handle.bounds.midX, y: handle.bounds.midY), to: nil)
        XCTAssertGreaterThan(handle.frame.width, 0, "the handle is laid out")
        let top = pane.nameFields[0].convert(pane.nameFields[0].bounds, to: pane.holder)
        let to = pane.holder.convert(NSPoint(x: 40, y: top.minY + 1), to: nil)
        func event(_ type: NSEvent.EventType, _ at: NSPoint) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                    context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        handle.mouseDown(with: try event(.leftMouseDown, from))
        handle.mouseDragged(with: try event(.leftMouseDragged, to))
        XCTAssertFalse(pane.dropLine.isHidden, "the line shows where it goes")
        handle.mouseUp(with: try event(.leftMouseUp, to))
        await settledVideo(sc) { pane.shown?.first?.name == "Stage 2" }
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 2", "Stage 1", "Side screen"])
        await assertUndoNames("move_stage", store)
        let v = try await movieIO()
        func stagesListed() -> [String] {
            v.stageChoices.compactMap { choice in
                guard case .stage(let id) = choice else { return nil }
                return self.store.model?.stages.first { $0.id == id }?.raw["name"]?.stringValue
            }
        }
        await soon("the pop-up follows") { stagesListed() == ["Stage 2", "Stage 1", "Side screen"] }
        _ = await store.undo()
        await settledVideo(sc) { pane.shown?.first?.name == "Stage 1" }
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 1", "Side screen", "Stage 2"])
        await soon("the pop-up follows the undo") { stagesListed() == ["Stage 1", "Side screen", "Stage 2"] }
        _ = await store.redo()
        await settledVideo(sc) { pane.shown?.first?.name == "Stage 2" }
    }

    /// A4: a stage's name typed in its row and Return → the row, the stage editor's title and the
    /// Video cue's pop-up show it; undo puts the old name back; an empty name is refused, the old
    /// name staying.
    func testVideoOutputsNameTypedInPlace() async throws {
        try await openVideoShow()
        let sc = await videoSettings()
        let pane = sc.videoPane
        await settledVideo(sc) { pane.nameFields.count == 2 }
        let editor = sc.openStageEditor(Self.stage)
        let v = try await movieIO()
        let field = pane.nameFields[0]
        field.stringValue = "Main"
        pane.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field))
        await settledVideo(sc) { pane.shown?.first?.name == "Main" }
        await soon("the editor's title") { editor.window?.title == String(format: loc("stageEditor.title"), "Main") }
        await soon("the cue's pop-up") { v.stagePopup.titleOfSelectedItem?.hasPrefix("Main (") == true }
        await assertUndoNames("rename_stage", store)
        _ = await store.undo()
        await settledVideo(sc) { pane.shown?.first?.name == "Stage 1" }
        await soon { v.stagePopup.titleOfSelectedItem?.hasPrefix("Stage 1 (") == true }
        let again = pane.nameFields[0]
        again.stringValue = "  "
        pane.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: again))
        XCTAssertEqual(pane.messageLabel.stringValue, loc("settings.video.badName"))
        XCTAssertEqual(again.stringValue, "Stage 1", "the old name stays")
        await settledVideo(sc) { pane.shown?.first?.name == "Stage 1" }
    }

    /// #888: a stage some cue is on, its remove button → a question names the stage and each cue on it and
    /// says they will be broken; Cancel keeps the stage and its cues, nothing sent.
    func testAStageUsedByCuesAsksNamingItAndItsCuesAndCancelKeepsIt() async throws {
        try await openVideoShow()
        let sc = await videoSettings()
        let pane = sc.videoPane
        await settledVideo(sc) { pane.removeButtons.count == 2 }
        await soon("the movie is playable") { self.status(Self.movie) == nil }
        var asked: NSAlert?
        pane.presentAlert = { alert in
            asked = alert
            return .alertFirstButtonReturn  // Cancel
        }
        pane.removeButtons[0].performClick(nil)
        await pane.pending?.value
        let alert = try XCTUnwrap(asked, "it asks")
        XCTAssertEqual(alert.messageText, String(format: loc("settings.video.removeStage.title"), "Stage 1"))
        let movie = try XCTUnwrap(store.model?.cue(Self.movie))
        let label = WarningRows.cueLabel(movie, name: store.model?.listName(movie) ?? "")
        XCTAssertTrue(alert.informativeText.contains(label), "names the cue: \(alert.informativeText)")
        XCTAssertEqual(alert.buttons.map(\.title), [loc("edit.cancel"), loc("settings.video.removeStage.ok")])
        XCTAssertEqual(store.model?.stages.count, 2, "Cancel keeps the stage")
        XCTAssertEqual(pane.shown?.count, 2)
        XCTAssertNil(status(Self.movie), "and its cues are not broken")
    }

    /// #888: Delete on that question → the stage goes and its cue is broken naming the stage; the cue's
    /// I/O Stage menu then shows no stage and lists only the stages that remain; undo brings the
    /// stage back, mends the cue, and the menu lists it again, the cue's stage chosen.
    func testDeletingAStageUsedByCuesBreaksThemAndTheStageMenuFollowsAndUndoMendsThem() async throws {
        try await openVideoShow()
        let sc = await videoSettings()
        let pane = sc.videoPane
        let io = try await movieIO()
        await settledVideo(sc) { pane.removeButtons.count == 2 }
        await soon("the movie is playable") { self.status(Self.movie) == nil }
        XCTAssertTrue(stageMenu(io).contains { $0.hasPrefix("Stage 1 (") })
        pane.presentAlert = { _ in .alertSecondButtonReturn }  // Delete
        pane.removeButtons[0].performClick(nil)
        await settledVideo(sc) { pane.shown?.count == 1 }
        XCTAssertEqual(pane.messageLabel.stringValue, "")
        let reason = String(
            format: loc("problem.stage_missing").replacingOccurrences(of: "{stage}", with: "%@"), "Stage 1")
        await soon("broken, naming the stage") { self.brokenTip(Self.movie)?.contains(reason) == true }
        await soon("the Stage menu no longer lists it") {
            !self.stageMenu(io).contains { $0.hasPrefix("Stage 1 (") }
        }
        XCTAssertEqual(
            io.stagePopup.titleOfSelectedItem, loc("inspector.io.stageNone"), "a deleted stage reads as no stage")
        XCTAssertEqual(
            stageMenu(io).filter { $0.contains("Side screen") }.count, 1, "the remaining stage is listed")
        _ = await store.undo()
        await settledVideo(sc) { pane.shown?.count == 2 }
        await soon("mended") { self.status(Self.movie) == nil }
        await soon("the menu lists it again with it chosen") {
            io.stagePopup.titleOfSelectedItem?.hasPrefix("Stage 1 (") == true
        }
    }

    /// The stage-delete question names the cue once, never splits "I/O" over two lines, and the
    /// builder has no sentence naming cues for none.
    func testTheStageDeleteQuestionIsWordedWithoutRepeatsAndKeepsIOTogether() {
        for cues in [["Cue 5 “Intro”"], ["Cue 1 “A”", "Cue 2 “B”"]] {
            let text = VideoSettingsPane.removeStageAlert(stage: "Side", cues: cues).informativeText
            XCTAssertFalse(text.lowercased().contains("the cue cue"), text)
            XCTAssertEqual(text.components(separatedBy: "cue ").count - 1, 0, "no repeated noun: \(text)")
            XCTAssertFalse(text.contains("I/O"), "the slash is joined so the wrap cannot split it")
            XCTAssertTrue(text.contains("I\u{2060}/\u{2060}O\u{00A0}tab"), text)
        }
        let none = VideoSettingsPane.removeStageAlert(stage: "Side", cues: []).informativeText
        XCTAssertEqual(none, loc("settings.video.removeStage.none"))
        XCTAssertFalse(none.contains(": ."), none)
    }

    /// #888: a stage no cue is on, its remove button → it goes at once, no question.
    func testAStageNoCueIsOnIsRemovedWithoutAQuestion() async throws {
        try await openVideoShow()
        let sc = await videoSettings()
        let pane = sc.videoPane
        await settledVideo(sc) { pane.removeButtons.count == 2 }
        let (id, command) = VideoSettingsPane.newStage(on: nil, in: store.model)
        guard case .success = await store.send(command: command) else { return XCTFail("add stage") }
        await settledVideo(sc) { pane.shown?.count == 3 }
        var asked = false
        pane.presentAlert = { _ in
            asked = true
            return .alertFirstButtonReturn
        }
        let at = try XCTUnwrap(pane.shown?.firstIndex { $0.id == id })
        pane.removeButtons[at].performClick(nil)
        await settledVideo(sc) { pane.shown?.count == 2 }
        XCTAssertFalse(asked, "no question")
        XCTAssertNil(sc.window?.attachedSheet)
    }

    /// #888: with cues idle a stage goes (undoable); with one playing the removal is refused at once, unasked.
    func testVideoOutputsRemoveOfAStageWithACuePlayingIsRefused() async throws {
        try await openVideoShow()
        let sc = await videoSettings()
        let pane = sc.videoPane
        await settledVideo(sc) { pane.removeButtons.count == 2 }
        await soon("the movie is playable") { self.status(Self.movie) == nil }
        // The cue playing on it: refused, naming the stage and the cue; the row and the cue stay.
        click(Self.movie)
        try await go()
        try await play(0.3)
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"))
        var asked = false
        pane.presentAlert = { _ in
            asked = true
            return .alertSecondButtonReturn  // Delete
        }
        pane.removeButtons[0].performClick(nil)
        let number = try XCTUnwrap(store.model?.cue(Self.movie)?.number)
        XCTAssertNotEqual(pane.messageLabel.stringValue, "", "refused at once")
        await pane.pending?.value
        XCTAssertFalse(asked, "no question about a stage that cannot go")
        XCTAssertEqual(pane.messageLabel.stringValue, String(format: loc("settings.video.inUse"), "Stage 1", number))
        XCTAssertEqual(pane.shown?.count, 2, "the row stays")
        XCTAssertEqual(status(Self.movie), loc("cue.state.running"))
    }

    /// B2: a name typed in the stage editor → the Video Outputs row, the window's title and the
    /// cue's pop-up follow; one undo restores the name everywhere.
    func testStageEditorRenameUpdatesEverywhere() async throws {
        try await openVideoShow()
        let sc = await videoSettings()
        let pane = sc.videoPane
        let v = try await movieIO()
        wc.inspector.videoIO.editStageButton.performClick(nil)
        let editor = try XCTUnwrap(sc.stageEditors[Self.stage], "Edit beside the pop-up opened it")
        editor.nameField.stringValue = "Main"
        editor.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: editor.nameField))
        await settledVideo(sc) { pane.shown?.first?.name == "Main" }
        XCTAssertEqual(editor.window?.title, String(format: loc("stageEditor.title"), "Main"))
        await soon("the cue's pop-up") { v.stagePopup.titleOfSelectedItem?.hasPrefix("Main (") == true }
        _ = await store.undo()
        await settledVideo(sc) { pane.shown?.first?.name == "Stage 1" }
        XCTAssertEqual(editor.window?.title, String(format: loc("stageEditor.title"), "Stage 1"))
        await soon { v.stagePopup.titleOfSelectedItem?.hasPrefix("Stage 1 (") == true }
        XCTAssertEqual(store.document?.canUndo, false, "one step")
    }

    /// B21: a still playing on Stage 1 (on V1) → its region typed to the stage's left half in the
    /// editor: V1 shows that half (the region fills its route) while the cue plays on, no alert.
    func testStageEditorEditWhilePlayingFollows() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        var alerts: [String] = []
        wc.editor.notify = { alerts.append($0) }
        click(Self.still)
        try await go()
        try await play(0.3)
        func right() async -> [[UInt8]] {
            guard case .success(let ok) = await engine.request(.displayProbe(display: "V1", points: [[0.75, 0.3]])),
                case .stageProbe(_, let colours)? = ok.data
            else { return [] }
            return colours
        }
        let red: [UInt8] = [255, 0, 0, 255]
        let green: [UInt8] = [0, 255, 0, 255]
        await soon("the card's top right on V1's right") { await right() == [green] }
        let sc = await videoSettings()
        let editor = sc.openStageEditor(Self.stage)
        editor.regionWidthField.stringValue = "960"
        editor.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: editor.regionWidthField))
        await settledVideo(sc) { editor.regions.first?.bounds.width == 960 }
        try await play(0.2)
        await soon("the left half fills V1") { await right() == [red] }
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "the cue plays on")
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        XCTAssertEqual(alerts, [])
    }

    /// D1: the movie's I/O tab → the stage pop-up shows its stage with where it goes in brackets;
    /// beside it Monitor, the stage's size and Edit.
    func testVideoCueIOStageRowLayout() async throws {
        try await openVideoShow()
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        let v = try await movieIO()
        await soon {
            await self.store.refreshVideoOutputs()
            return v.stagePopup.titleOfSelectedItem == "Stage 1 (Virtual V1)"
        }
        XCTAssertEqual(v.stageSizeLabel.stringValue, "1920 × 1080")
        XCTAssertEqual(v.editStageButton.title, loc("inspector.io.editStage"))
        XCTAssertTrue(v.editStageButton.isEnabled)
        XCTAssertTrue(v.monitorButton.isEnabled)
        let row = try XCTUnwrap(v.stagePopup.superview)
        XCTAssertTrue([v.monitorButton, v.stageSizeLabel, v.editStageButton].allSatisfy { $0.superview === row })
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let xs = [v.stagePopup, v.monitorButton, v.stageSizeLabel, v.editStageButton].map {
            $0.convert($0.bounds, to: nil).minX
        }
        XCTAssertEqual(xs, xs.sorted(), "pop-up, Monitor, size, Edit")
        // A stage whose regions go nowhere says so.
        _ = await store.send(command: .setRegionRoute(stage: Self.stage, Self.stage, route: nil))
        await soon {
            v.stagePopup.titleOfSelectedItem
                == String(format: loc("video.route.title"), "Stage 1", loc("video.stage.noOutputs"))
        }
    }

    /// D2: the stage pop-up's menu → none, a separator, the stages' heading (not chosen), each stage
    /// with where it goes, a separator, the item opening Video settings, and a submenu of new
    /// stages: empty, and one per route.
    func testVideoCueIOStagePopupItems() async throws {
        try await openVideoShow()
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        let v = try await movieIO()
        await soon {
            await self.store.refreshVideoOutputs()
            return v.stagePopup.titleOfSelectedItem == "Stage 1 (Virtual V1)"
        }
        XCTAssertEqual(
            stageMenu(v),
            [
                loc("inspector.io.stageNone"), "-", loc("inspector.io.stagesHeading"), "Stage 1 (Virtual V1)",
                "Side screen (\(String(format: loc("video.route.noDisplayNamed"), "Output 2")))", "-",
                loc("inspector.io.stageSettings"), loc("inspector.io.newStage"),
            ])
        let items = try XCTUnwrap(v.stagePopup.menu?.items)
        XCTAssertFalse(items[2].isEnabled, "the heading is not chosen")
        let sub = try XCTUnwrap(items.last?.submenu)
        XCTAssertEqual(
            sub.items.map { $0.isSeparatorItem ? "-" : $0.title },
            [loc("settings.video.addEmpty"), "-", "Output 1 (Virtual V1)", "Output 2 (no display)"])
    }

    /// D3: a stage picked → the cue is on it and the size beside it follows; undo restores. None
    /// picked → the pop-up shows none and no size, and the cue is broken for want of a stage (Q300).
    func testVideoCueIOPickStageAndUnpatched() async throws {
        try await openVideoShow()
        let v = try await movieIO()
        let side = try XCTUnwrap(stageMenu(v).first { $0.hasPrefix("Side screen (") })
        pickStage(side, v)
        await soon("on the side screen") { self.movieStage == Self.side.raw }
        await soon { v.stageSizeLabel.stringValue == "1280 × 720" }
        XCTAssertEqual(v.stagePopup.titleOfSelectedItem, side)
        _ = await store.undo()
        await soon("back on Stage 1") { self.movieStage == Self.stage.raw }
        await soon { v.stageSizeLabel.stringValue == "1920 × 1080" }
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let withStage = [v.stagePopup, v.monitorButton, v.editStageButton].map { $0.frame }
        pickStage(loc("inspector.io.stageNone"), v)
        await soon("on no stage") { self.movieStage == nil }
        await soon { v.stagePopup.titleOfSelectedItem == loc("inspector.io.stageNone") }
        XCTAssertEqual(v.stageSizeLabel.stringValue, "")
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(
            [v.stagePopup, v.monitorButton, v.editStageButton].map { $0.frame }, withStage,
            "the row keeps its layout with no stage")
        XCTAssertFalse(v.editStageButton.isEnabled)
        await soon("broken: no stage") { self.brokenTip(Self.movie)?.contains(loc("problem.no_stage")) == true }
    }

    /// D4: the Video settings item → the settings window opens on Video Outputs; the cue's pop-up
    /// still shows its stage and nothing is sent.
    func testVideoCueIOOpenVideoSettingsItem() async throws {
        try await openVideoShow()
        let v = try await movieIO()
        let before = v.stagePopup.titleOfSelectedItem
        let canUndo = store.document?.canUndo
        pickStage(loc("inspector.io.stageSettings"), v)
        let sc = try XCTUnwrap(wc.existingSettingsWindow)
        await soon("the settings window is up on Video") { sc.window?.isVisible == true && sc.shownPage == .video }
        XCTAssertEqual(v.stagePopup.titleOfSelectedItem, before, "the cue's stage is shown still")
        XCTAssertEqual(movieStage, Self.stage.raw)
        XCTAssertEqual(store.document?.canUndo, canUndo, "nothing sent")
    }

    /// D5: the new-stage submenu's empty stage → a stage is added and the cue put on it, one undo
    /// step, its editor not opened; a route's entry makes a stage on that route sized as it and puts
    /// the cue on it.
    func testVideoCueIONewStageSubmenu() async throws {
        try await openVideoShow()
        let v = try await movieIO()
        func newStage(_ title: String) throws {
            let sub = try XCTUnwrap(v.stagePopup.menu?.items.last?.submenu)
            let item = try XCTUnwrap(sub.items.first { $0.title == title })
            XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(item.action), to: item.target, from: item))
        }
        try newStage(loc("settings.video.addEmpty"))
        await soon("a stage added, the cue on it") {
            self.store.model?.stages.count == 3 && self.movieStage == self.store.model?.stages.last?.id.raw
        }
        XCTAssertEqual(store.model?.stages.last?.raw["name"]?.stringValue, "Stage 2")
        await soon { v.stagePopup.titleOfSelectedItem?.hasPrefix("Stage 2 (") == true }
        XCTAssertTrue(wc.existingSettingsWindow?.stageEditors.isEmpty ?? true, "no editor opened")
        _ = await store.undo()
        await soon("one undo") { self.store.model?.stages.count == 2 && self.movieStage == Self.stage.raw }
        try newStage("Output 2 (no display)")
        await soon("on a stage on Output 2") {
            self.store.model?.stages.count == 3 && self.movieStage == self.store.model?.stages.last?.id.raw
        }
        let stage = try XCTUnwrap(store.model?.stages.last)
        XCTAssertEqual(stage.raw["width"]?.doubleValue, 1280)
        XCTAssertEqual(RegionRow.of(stage).map(\.route), [ModelID("00000000-0000-0000-0000-0000000000f2")])
    }

    /// D6: Edit beside the pop-up → the stage's editor opens; Monitor opens its monitor; with the
    /// cue on no stage both are off.
    func testVideoCueIOEditAndMonitorButtons() async throws {
        try await openVideoShow()
        let v = try await movieIO()
        v.editStageButton.performClick(nil)
        let editor = try XCTUnwrap(wc.existingSettingsWindow?.stageEditors[Self.stage])
        XCTAssertEqual(editor.window?.title, String(format: loc("stageEditor.title"), "Stage 1"))
        v.monitorButton.performClick(nil)
        await soon("its monitor is open") {
            await self.store.refreshVideoOutputs()
            return self.store.videoOutputs.stages.first { $0.stage == Self.stage }?.monitor == true
        }
        pickStage(loc("inspector.io.stageNone"), v)
        await soon("on no stage") { self.movieStage == nil }
        await soon { !v.editStageButton.isEnabled && !v.monitorButton.isEnabled }
    }

    /// D7: a stage whose route has no display on this Mac → its item says so in its brackets, and a
    /// cue on it plays without being marked broken.
    func testVideoCueIOStageWithoutDisplayNote() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        let v = try await movieIO()
        let note = String(format: loc("video.route.noDisplayNamed"), "Output 1")
        await soon { v.stagePopup.titleOfSelectedItem == "Stage 1 (\(note))" }
        click(Self.still)
        try await go()
        try await play(0.3)
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "plays, unseen, not broken")
    }

    /// E3: a still playing on Stage 1 through Output 1 on V1 → Output 1 removed on Output Routing:
    /// the cue keeps running, its picture leaves V1, no alert.
    func testRoutesRemoveWhilePlayingKeepsCueRunning() async throws {
        try await openVideoShow()
        await soon { self.store.mediaDurations[Self.still]?.picture?.type == "still" }
        _ = await store.setStageDisplay(Self.stage, display: "V1")
        var alerts: [String] = []
        wc.editor.notify = { alerts.append($0) }
        click(Self.still)
        try await go()
        try await play(0.3)
        let shown = await frameOn("V1")
        XCTAssertEqual(shown, 0, "the still on V1")
        let sc = await videoSettings()
        let routing = sc.videoRoutingPane
        await settledVideo(sc) { routing.removeButtons.count == 2 }
        routing.removeButtons[0].performClick(nil)
        await settledVideo(sc) { routing.shown?.count == 1 }
        try await play(0.3)
        await soon("V1 shows nothing") { await self.frameOn("V1") == nil }
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "the cue runs on")
        XCTAssertEqual(routing.messageLabel.stringValue, "")
        XCTAssertNil(sc.window?.attachedSheet)
        XCTAssertEqual(alerts, [])
    }
}

// MARK: The desktops behind the stages

extension VideoCueTests {
    /// What is left of the output display once a panic took the stage's black down is a black desktop.
    func testNothingShowsAfterAPanic() async throws {
        try await openVideoShow { folder in
            let show = folder.appendingPathComponent("Video.openlab")
            let text = try String(contentsOf: show, encoding: .utf8)
            try text.replacingOccurrences(of: "\"keep_black\": false", with: "\"keep_black\": true")
                .write(to: show, atomically: true, encoding: .utf8)
        }
        guard case .success = await store.setStageDisplay(Self.stage, display: "V1") else {
            return XCTFail("display")
        }
        let projector = DesktopStandIn(DesktopStandIn.two)
        app.desktop = projector.blackout(in: engine.folder, defaults: nil)
        app.backstop.readDisplays = {
            [BackstopDisplay(id: "V1", frame: BlackBackstopTests.v1Frame, hasMenuBar: false)]
        }
        app.backstop.displaysChanged()
        let store = store
        wc.setShowMode(true)
        await soon("Show Mode") { store.document?.showMode == true }
        click(Self.movie)
        try await go()
        try await play(0.5)
        // The stages' states are told at most every 100 ms of the device's time.
        await soon("the movie is on V1, over the app's black") {
            try? await self.play(0.11)
            return await self.frameOn("V1") != nil && self.app.backstop.windows["V1"] != nil
        }
        let chosen = await app.chooseDesktops(#selector(AppDelegate.blackOutDesktops(_:)))
        XCTAssertTrue(chosen, "in Show Mode too")
        XCTAssertNotNil(app.backstop.windows["V1"], "the stage's black is no part of it")

        let esc = Task { await self.app.panicAll() }
        _ = await esc.value
        try await play(6)
        await soon("the picture and the stage's black are gone") {
            try? await self.play(0.11)
            return await self.frameOn("V1") == nil && self.app.backstop.windows["V1"] == nil
                && self.status(Self.movie) != loc("cue.state.running")
        }
        XCTAssertTrue(projector.isBlack("D2"), "what is left is black")
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, "")
        XCTAssertNil(wc.window?.attachedSheet)

        click(Self.movie)
        try await go()
        try await play(0.5)
        await soon("the next Video cue plays as ever") { await self.frameOn("V1") != nil }
    }
}
