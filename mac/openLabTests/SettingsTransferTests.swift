// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// Workspace settings import and export, and patches dragged between workspaces: driven as the
/// operator drives them (the footer's buttons, the checklist's keys, a patch row's handle and a drop
/// on a page) against the real engine, and read from the model and the controls. Each flow of the
/// feature has a test named after it. Shares the engine of `WorkspaceSettingsTests`.
extension WorkspaceSettingsTests {
    private func newWorkspace(named name: String? = nil, on custom: TestEngine? = nil) async throws
        -> (Rig, WorkspaceWindowController)
    {
        let engine: TestEngine = custom ?? self.engine
        let app = try await Rig.open(nil, on: engine)
        guard case .success(let ok) = await app.client.send({ .request(id: $0, .new) }),
            case .opened(let doc)? = ok.data
        else {
            XCTFail("new")
            throw TestEngineError.notConnected
        }
        let rig = Rig(engine: engine, workspace: doc)
        guard await rig.connect() else { throw TestEngineError.notConnected }
        await assertEventually("the new workspace loaded") { rig.store.model != nil }
        let wc = WorkspaceWindowController(store: rig.store)
        await wc.showSettings().value
        let sc = wc.settingsWindow
        // The sheet is not put on screen; the test reads and drives it.
        sc.presentImportSheet = { _ in }
        addTeardownBlock { @MainActor in sc.close() }
        sc.window?.makeFirstResponder(nil)
        owners.append(wc)
        return (rig, wc)
    }

    private func tempURL(_ name: String) -> URL {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(
            "openlab-transfer-" + UUID().uuidString, isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: folder) }
        return folder.appendingPathComponent(name)
    }

    private func number(_ rig: Rig, _ key: String) -> Double? { rig.store.model?.settings[key]?.doubleValue }

    private func set(_ rig: Rig, _ type: String, _ value: Double) async {
        guard case .success = await rig.store.send(command: .setWorkspaceNumber(type, value)) else {
            return XCTFail("set \(type)")
        }
    }

    /// Exports the workspace through the Export button and returns the file written.
    private func export(_ wc: WorkspaceWindowController, as name: String = "Rig.openlabsettings") async throws -> URL {
        let url = tempURL(name)
        let sc = wc.settingsWindow
        sc.chooseExportFile = { _ in url }
        sc.exportButton.performClick(nil)
        await assertEventually("the file was written") { FileManager.default.fileExists(atPath: url.path) }
        return url
    }

    /// Chooses Import > file, with `url` picked, and waits for the checklist.
    private func importFile(_ url: URL, into sc: WorkspaceSettingsWindowController) async throws
        -> SettingsImportSheet
    {
        sc.chooseImportFile = { url }
        await sc.beginImport(.file(url)).value
        return try XCTUnwrap(sc.importSheet, "the checklist appeared: \(sc.model.message ?? "no message")")
    }

    private func key(_ chars: String, in table: NSTableView) {
        let event = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
            characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: 0)
        if let event { table.keyDown(with: event) }
    }

    private func networkNames(_ rig: Rig) -> [String] {
        (rig.store.model?.networkPatches ?? []).map { $0.raw["name"]?.stringValue ?? "" }
    }

    private func patchNames(_ rig: Rig) -> [String] {
        (rig.store.model?.patches ?? []).map { $0.raw["name"]?.stringValue ?? "" }
    }

    /// Exports `from`, then imports only `group` of it into `into` through the checklist.
    private func importOnly(
        _ group: SettingsGroup, from wcA: WorkspaceWindowController, into wcB: WorkspaceWindowController
    )
        async throws
    {
        let url = try await export(wcA)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        sheet.toggle(row: try XCTUnwrap(sheet.groups.firstIndex(of: group), "the file holds \(group)"))
        XCTAssertEqual(sheet.ticked, [group])
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertNil(sc.model.message, "not refused")
    }

    /// Sends `command`; a refusal fails the test with the engine's reason.
    private func send(_ rig: Rig, _ command: Command) async throws {
        _ = try await rig.store.send(command: command).get()
    }

    // MARK: Flows

    func testSettingsWindowFooterShowsImportAndExportAndExportSavesSettingsNotCues() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        await wc.showSettings().value
        let sc = wc.settingsWindow
        addTeardownBlock { @MainActor in sc.close() }
        owners.append(wc)
        XCTAssertGreaterThan(rig.store.model?.cueCount ?? 0, 0, "the show has cues")
        await set(rig, "panic_duration", 7)
        for page in SettingsPage.allCases {
            sc.tabs.selectTabViewItem(withIdentifier: page.rawValue)
            sc.window?.contentView?.layoutSubtreeIfNeeded()
            for button in [sc.importButton, sc.exportButton] {
                XCTAssertTrue(button.isDescendant(of: sc.window?.contentView ?? NSView()), "\(page)")
                XCTAssertFalse(button.isHidden)
                XCTAssertTrue(button.isEnabled)
            }
        }
        // A cue and its media do not travel: the file is the settings.
        let url = try await export(wc, as: "My Rig.openlabsettings")
        XCTAssertEqual(url.pathExtension, SettingsFile.fileExtension)
        let text = try String(contentsOf: url, encoding: .utf8)
        let json = try XCTUnwrap(JSONValue.parse(text))
        XCTAssertEqual(json["settings"]?["panic_duration"]?.doubleValue, 7)
        XCTAssertNotNil(json["patches"])
        XCTAssertNil(json["cue_lists"])
        XCTAssertFalse(text.contains("\"media\""))
        XCTAssertFalse(text.contains("\"cues\""))
    }

    func testImportFromAFileAsksForGroupsAndReplacesTheCurrentValuesAtOnce() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        await set(a, "panic_duration", 7)
        await set(a, "min_go_interval", 2)
        guard
            case .success = await a.store.send(
                command: .setNetworkPatch(a.store.model!.networkPatches[0].id, "name", .string("Console")))
        else { return XCTFail("rename") }
        let url = try await export(wcA)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        XCTAssertEqual(
            sheet.groups, [.general, .keys, .oscControls, .templates, .audio, .network, .video, .osc, .audition])
        XCTAssertFalse(sheet.importButton.isEnabled, "nothing is replaced until it is ticked")
        key("a", in: sheet.table)
        XCTAssertEqual(sheet.ticked, Set(SettingsGroup.allCases))
        XCTAssertTrue(sheet.importButton.isEnabled)
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertNil(sc.importSheet)
        XCTAssertEqual(number(b, "panic_duration"), 7)
        XCTAssertEqual(number(b, "min_go_interval"), 2)
        XCTAssertEqual(networkNames(b), ["Console"])
        // The pages show them.
        sc.tabs.selectTabViewItem(withIdentifier: "general")
        sc.redraw()
        XCTAssertEqual(sc.panicField.stringValue, "7")
        XCTAssertEqual(b.store.document?.dirty, true)
    }

    /// What a destination sends comes in with the network settings, and a destination of OSC messages, whose
    /// file says nothing about it, puts one that was changed back to OSC.
    func testWhatADestinationSendsComesWithTheNetworkSettings() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        for type in ["text", "osc"] {
            guard
                case .success = await a.store.send(
                    command: .setNetworkPatch(a.store.model!.networkPatches[0].id, "message", .string(type)))
            else { return XCTFail("type") }
            let sc = wcB.settingsWindow
            let sheet = try await importFile(try await export(wcA), into: sc)
            key("a", in: sheet.table)
            sheet.importButton.performClick(nil)
            await sc.edits.answered()
            XCTAssertEqual(NetworkMessageType(patch: b.store.model!.networkPatches[0].raw).rawValue, type)
        }
    }

    func testChecklistKeysMoveTickAllAndNoneAndOnlyTickedGroupsChange() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        await set(a, "panic_duration", 7)
        guard
            case .success = await a.store.send(
                command: .setNetworkPatch(a.store.model!.networkPatches[0].id, "name", .string("Console")))
        else { return XCTFail("rename") }
        let url = try await export(wcA)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        XCTAssertEqual(sheet.table.selectedRow, 0)
        key(String(UnicodeScalar(NSDownArrowFunctionKey)!), in: sheet.table)
        XCTAssertEqual(sheet.table.selectedRow, 1)
        key(String(UnicodeScalar(NSUpArrowFunctionKey)!), in: sheet.table)
        XCTAssertEqual(sheet.table.selectedRow, 0)
        key(" ", in: sheet.table)
        XCTAssertEqual(sheet.ticked, [.general])
        key(" ", in: sheet.table)
        XCTAssertEqual(sheet.ticked, [])
        key("a", in: sheet.table)
        XCTAssertEqual(sheet.ticked.count, SettingsGroup.allCases.count)
        key("n", in: sheet.table)
        XCTAssertEqual(sheet.ticked, [])
        XCTAssertFalse(sheet.importButton.isEnabled)
        key(" ", in: sheet.table)  // General only
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(number(b, "panic_duration"), 7)
        XCTAssertEqual(networkNames(b), ["Network 1"], "the unticked group stays as it was")
    }

    func testImportFromAnotherOpenWorkspaceListsItByNameAndLeavesItUnchanged() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        wcA.workspaceName = "Main Stage"
        await set(a, "panic_duration", 9)
        wcB.otherWorkspaces = { [wcA] in [SettingsSource(name: wcA.workspaceName, store: wcA.store)] }
        let sc = wcB.settingsWindow
        sc.otherWorkspaces = wcB.otherWorkspaces
        let titles = sc.importMenu().items.map(\.title)
        XCTAssertTrue(
            titles.contains(String(format: loc("settings.transfer.workspaceItem"), "Main Stage")), "\(titles)")
        let before = a.store.model?.settings
        await sc.beginImport(.workspace(SettingsSource(name: "Main Stage", store: wcA.store))).value
        let sheet = try XCTUnwrap(sc.importSheet)
        sheet.setAll(true)
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(number(b, "panic_duration"), 9)
        XCTAssertEqual(a.store.model?.settings, before, "the source is not changed")
    }

    func testImportFromTheAppsDefaultsResetsJustTheTickedGroups() async throws {
        let (rig, wc) = try await newWorkspace()
        let sc = wc.settingsWindow
        await set(rig, "panic_duration", 9)
        guard case .success = await rig.store.send(command: .setSwitch(.lockPlayhead, false)) else {
            return XCTFail("switch")
        }
        guard case .success = await rig.store.send(command: .setWorkspaceNumber("output_max_db", 6)) else {
            return XCTFail("limit")
        }
        await sc.beginImport(.defaults).value
        let sheet = try XCTUnwrap(sc.importSheet)
        XCTAssertFalse(sheet.groups.contains(.network), "no built-in destinations")
        key(" ", in: sheet.table)  // General
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(number(rig, "panic_duration"), 1)
        XCTAssertEqual(rig.store.model?.settings["lock_playhead"], .bool(true))
        XCTAssertEqual(number(rig, "output_max_db"), 6, "Audio was not ticked")
    }

    func testAnImportThenUndoBringsThePreviousSettingsBackInOneStep() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        await set(a, "panic_duration", 7)
        guard
            case .success = await a.store.send(
                command: .setNetworkPatch(a.store.model!.networkPatches[0].id, "name", .string("Console")))
        else { return XCTFail("rename") }
        let url = try await export(wcA)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        sheet.setAll(true)
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(number(b, "panic_duration"), 7)
        guard case .success = await b.store.undo() else { return XCTFail("undo") }
        XCTAssertEqual(number(b, "panic_duration"), 1)
        XCTAssertEqual(networkNames(b), ["Network 1"], "both groups came back with the one undo")
        XCTAssertEqual(b.store.document?.canUndo, false)
        XCTAssertEqual(b.store.document?.dirty, true, "an undone import still marks the workspace as edited")
    }

    /// Reset sends the map of defaults, which must not clear the audition keys.
    func testTheDefaultKeyMapHoldsTheAuditionKeys() {
        let keys = SettingsFile.wholeKeyMap(nil)
        XCTAssertEqual(keys["audition_go"], KeyChord(" ", [.option]).hotkeyJSON)
        XCTAssertEqual(keys["audition_preview"], KeyChord("v", [.option]).hotkeyJSON)
    }

    /// A settings file from before the audition keys, with Option-V on another action: that action keeps it,
    /// Audition Preview gets none, Audition GO its default, and the import is not refused.
    func testAnOlderFileWithOptionVOnAnotherActionStillBringsItsKeys() async throws {
        let (rig, wc) = try await newWorkspace()
        let url = tempURL("older.openlabsettings")
        let optionV = #"{"key": "v", "modifiers": {"shift": false, "control": false, "alt": true, "command": false}}"#
        try Data(#"{"openlab_settings": 1, "settings": {"hotkeys": {"pause_all": \#(optionV)}}}"#.utf8).write(to: url)
        let sc = wc.settingsWindow
        let sheet = try await importFile(url, into: sc)
        sheet.setAll(true)
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(rig.store.model?.hotkey(.pauseAll), KeyChord("v", [.option]).hotkeyJSON)
        XCTAssertNil(rig.store.model?.hotkey(.auditionPreview))
        XCTAssertEqual(rig.store.model?.hotkey(.auditionGo), KeyChord(" ", [.option]).hotkeyJSON)
    }

    func testDamagedTooLargeNewerAndOutOfRangeFilesAreRefusedOrDroppedWithAWarning() async throws {
        let (rig, wc) = try await newWorkspace()
        let sc = wc.settingsWindow
        func refused(_ data: Data, _ key: String, _ file: String = "bad.openlabsettings") async throws {
            let url = tempURL(file)
            try data.write(to: url)
            sc.model.message = nil
            await sc.beginImport(.file(url)).value
            XCTAssertNil(sc.importSheet, key)
            XCTAssertEqual(sc.model.message, loc(key))
        }
        try await refused(Data("not json at all {".utf8), "settings.transfer.error.damaged")
        try await refused(Data(repeating: 0x20, count: SettingsFile.maxBytes + 1), "settings.transfer.error.tooLarge")
        try await refused(
            Data(#"{"openlab_settings": 2, "settings": {"panic_duration": 3}}"#.utf8), "settings.transfer.error.newer")
        try await refused(Data(#"{"openlab_settings": 1, "settings": {}}"#.utf8), "settings.transfer.error.empty")
        // An out-of-range value is left out, named; the rest comes in.
        let url = tempURL("range.openlabsettings")
        try Data(#"{"openlab_settings": 1, "settings": {"panic_duration": 999, "min_go_interval": 3}}"#.utf8)
            .write(to: url)
        let sheet = try await importFile(url, into: sc)
        XCTAssertTrue(
            sheet.window.contentView?.subviews.flatMap(\.subviews).contains {
                ($0 as? NSTextField)?.stringValue.contains("panic_duration") == true
            } == true, "the warning names the value")
        sheet.setAll(true)
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(number(rig, "min_go_interval"), 3)
        XCTAssertEqual(number(rig, "panic_duration"), 1)
        // A value the engine refuses refuses the whole import: nothing is half-applied.
        let clash = tempURL("clash.openlabsettings")
        var keys = SettingsFile.wholeKeyMap(nil)
        keys.set("pause_all", keys["go"] ?? .null)
        let body: JSONValue = .object([
            "openlab_settings": .int(1),
            "settings": .object(["panic_duration": .double(5), "hotkeys": keys]),
        ])
        try JSONEncoder().encode(body).write(to: clash)
        let second = try await importFile(clash, into: sc)
        second.setAll(true)
        second.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(number(rig, "panic_duration"), 1, "the refused import changed nothing")
        XCTAssertNotNil(sc.model.message)
    }

    func testMachineBoundItemsAreNamedAndAPatchToAMissingDeviceShowsAsUnavailable() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        let patch = try XCTUnwrap(a.store.model?.patches.first?.id)
        // The exporting Mac had its patch on a device this one lacks.
        let url = tempURL("far.openlabsettings")
        let file = SettingsFile.of(
            try XCTUnwrap(a.store.model),
            mappings: [patch.raw: PatchMapping(device: "Studio Interface 99", channels: [0, 1])])
        try file.encoded().write(to: url)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        let notes = sheet.table.numberOfRows
        XCTAssertEqual(notes, SettingsGroup.allCases.count)
        let text = (0..<notes).compactMap { sheet.table.view(atColumn: 0, row: $0, makeIfNecessary: true) }
            .flatMap { ($0 as? NSStackView)?.arrangedSubviews ?? [] }.compactMap { ($0 as? NSTextField)?.stringValue }
        XCTAssertTrue(text.contains(loc("settings.transfer.includes.audio")), "\(text)")
        XCTAssertTrue(text.contains(loc("settings.transfer.includes.osc")))
        XCTAssertTrue(text.contains(loc("settings.transfer.includes.network")))
        sheet.setAll(true)
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        await sc.model.refresh()
        let row = try XCTUnwrap(sc.model.patchRows.first { $0.id == patch })
        XCTAssertEqual(row.mapping?.device, "Studio Interface 99")
        XCTAssertEqual(
            sc.model.problem(of: row), .deviceMissing("Studio Interface 99"), "unavailable, never another device")
        XCTAssertEqual(sc.model.message, String(format: loc("settings.transfer.unavailable"), 1))
        _ = (a, b)
    }

    func testAPatchRowDraggedToAFolderIsAFileAndDroppedOnAnotherWorkspacesPageAddsItTwiceWithDistinctNames()
        async throws
    {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        let scA = wcA.settingsWindow
        let scB = wcB.settingsWindow
        scA.tabs.selectTabViewItem(withIdentifier: "audio")
        await assertEventually("rows drawn") { !scA.patchEditButtons.isEmpty }
        let patchA = try XCTUnwrap(a.store.model?.patches.first)
        let grips = scA.patchGrid.subviews.compactMap { $0 as? PatchGripView } + descendants(of: scA.patchGrid)
        let grip = try XCTUnwrap(grips.first)
        // The drag writes a file a Finder folder takes.
        let item = try dragItem(of: grip)
        let fileURL = try XCTUnwrap(item.string(forType: .fileURL).flatMap(URL.init(string:)))
        XCTAssertEqual(fileURL.pathExtension, SettingsFile.patchExtension)
        XCTAssertTrue(FileManager.default.fileExists(atPath: fileURL.path))
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
        board.clearContents()
        board.writeObjects([fileURL as NSURL])
        let dropB = try XCTUnwrap(scB.patchDrops[.audio])
        let before = patchNames(b)
        XCTAssertTrue(dropB.accept(board))
        await scB.edits.answered()
        XCTAssertEqual(patchNames(b).count, before.count + 1)
        XCTAssertTrue(dropB.accept(board))
        await scB.edits.answered()
        let names = patchNames(b)
        XCTAssertEqual(names.count, before.count + 2)
        XCTAssertEqual(Set(names).count, names.count, "distinct names: \(names)")
        XCTAssertEqual(patchNames(a), [patchA.raw["name"]?.stringValue ?? ""], "the source keeps it")
        // The drop onto the page of another kind is refused.
        XCTAssertFalse(try XCTUnwrap(scB.patchDrops[.network]).accept(board))
        XCTAssertEqual(scB.model.message, loc("settings.transfer.dropWrongPage"))
        // A network row works the same.
        scA.tabs.selectTabViewItem(withIdentifier: "network")
        await assertEventually("network rows") { !scA.networkFields.isEmpty }
        let netGrip = try XCTUnwrap(descendants(of: scA.networkGrid).first)
        let netItem = try dragItem(of: netGrip)
        let netBoard = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
        netBoard.clearContents()
        netBoard.writeObjects([netItem])
        XCTAssertTrue(try XCTUnwrap(scB.patchDrops[.network]).accept(netBoard))
        await scB.edits.answered()
        XCTAssertEqual(networkNames(b), ["Network 1", "Network 1 2"])
        XCTAssertEqual(networkNames(a), ["Network 1"])
    }

    /// Audio, Network, Video Outputs and Output Routing → each row has one grip, at its head, left of every
    /// other control of the row, as QLab's settings tables have. On Output Routing that one grip moves a row
    /// within the window, and once the drag leaves the window it is a copy out: the drop line goes and the
    /// release moves nothing.
    func testEveryPatchRowHasOneGripAtItsHeadAndLeavingTheWindowTurnsAMoveIntoACopy() async throws {
        let e = try await displayEngine()
        let (rig, wc) = try await newWorkspace(on: e)
        let sc = wc.settingsWindow
        await sc.model.addNetworkPatch()
        await assertEventually("a route") { !(rig.store.model?.routes.isEmpty ?? true) }
        if rig.store.model?.routes.count == 1 {
            let second = Command.addRoute(id: ModelID(uuid()), name: "Output 2", width: 1280, height: 720, index: 1)
            guard case .success = await rig.store.send(command: second) else { return XCTFail("second route") }
        }
        let window = try XCTUnwrap(sc.window)
        func x(_ view: NSView) -> CGFloat { view.convert(view.bounds, to: nil).minX }
        func check(_ page: String, grid: NSView, rows: [[NSView]], line: UInt = #line) {
            sc.tabs.selectTabViewItem(withIdentifier: page)
            window.contentView?.layoutSubtreeIfNeeded()
            let grips = descendants(of: grid)
            XCTAssertEqual(grips.count, rows.count, "one grip per row on \(page)", line: line)
            for (grip, row) in zip(grips, rows) {
                for view in row {
                    XCTAssertLessThan(x(grip), x(view), "the grip heads the row on \(page): \(view)", line: line)
                }
            }
        }
        await assertEventually("rows drawn") {
            !sc.patchEditButtons.isEmpty && !sc.networkFields.isEmpty
                && sc.videoRoutingPane.removeButtons.count == rig.store.model?.routes.count
                && sc.videoPane.removeButtons.count == rig.store.model?.stages.count
        }
        check("audio", grid: sc.patchGrid, rows: sc.patchNameFields.indices.map { [sc.patchNameFields[$0]] })
        check("network", grid: sc.networkGrid, rows: sc.networkDeleteButtons.map { [$0] })
        let stages = sc.videoPane
        check("video", grid: stages.grid, rows: stages.nameFields.indices.map { [stages.nameFields[$0]] })
        let routing = sc.videoRoutingPane
        check("videoRouting", grid: routing.grid, rows: routing.nameFields.indices.map { [routing.nameFields[$0]] })
        XCTAssertEqual(routing.handles, descendants(of: routing.grid), "the grip is the row's one handle")
        guard routing.handles.count >= 2 else { return XCTFail("two routes: \(routing.handles.count)") }
        let order = routeNames(rig)
        let grip = routing.handles[1]
        // No patch to carry, so leaving the window starts no real drag session in the test.
        grip.patch = { nil }
        func event(_ type: NSEvent.EventType, _ at: NSPoint) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                    context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        let from = grip.convert(NSPoint(x: grip.bounds.midX, y: grip.bounds.midY), to: nil)
        let top = routing.nameFields[0].convert(routing.nameFields[0].bounds, to: routing.holder)
        let above = routing.holder.convert(NSPoint(x: 40, y: top.minY + 1), to: nil)
        grip.mouseDown(with: try event(.leftMouseDown, from))
        grip.mouseDragged(with: try event(.leftMouseDragged, above))
        XCTAssertFalse(routing.dropLine.isHidden, "inside the window the drag moves the row")
        let outside = NSPoint(x: -40, y: above.y)
        grip.mouseDragged(with: try event(.leftMouseDragged, outside))
        XCTAssertTrue(routing.dropLine.isHidden, "out of the window it is a copy, not a move")
        grip.mouseUp(with: try event(.leftMouseUp, above))
        await sc.edits.answered()
        XCTAssertEqual(routeNames(rig), order, "nothing moved")

        // That copy let go back on its own page adds nothing; from elsewhere (a Finder file) it is taken.
        let own = routing.handles[0]
        XCTAssertTrue(own.window === window)
        let item = try dragItem(of: own)
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
        board.clearContents()
        board.writeObjects([item])
        let drop = try XCTUnwrap(sc.patchDrops[.route])
        XCTAssertFalse(drop.takes(from: own), "no copy cursor over its own window")
        XCTAssertFalse(drop.accept(board, from: own))
        await sc.edits.answered()
        XCTAssertEqual(routeNames(rig), order, "no duplicate route")
        XCTAssertTrue(drop.takes(from: nil), "a drag from outside openLab is taken")
        XCTAssertTrue(drop.takes(from: PatchGripView(kind: .route)), "a grip of another window is taken")

        // The Video grips say they move the row too; the Audio and Network ones only copy.
        XCTAssertEqual(own.toolTip, loc("settings.transfer.moveOrDragTip"))
        XCTAssertEqual(stages.handles.first?.toolTip, loc("settings.transfer.moveOrDragTip"))
        XCTAssertEqual(descendants(of: sc.patchGrid).first?.toolTip, loc("settings.transfer.dragTip"))
        XCTAssertEqual(descendants(of: sc.networkGrid).first?.toolTip, loc("settings.transfer.dragTip"))
    }

    /// What a drag of `grip` carries. No drag session ends here, so the file it wrote goes with the test.
    private func dragItem(of grip: PatchGripView) throws -> NSPasteboardItem {
        let item = try XCTUnwrap(grip.pasteboardItem())
        let url = try XCTUnwrap(item.string(forType: .fileURL).flatMap(URL.init(string:)))
        addTeardownBlock { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        return item
    }

    private func descendants(of view: NSView) -> [PatchGripView] {
        view.subviews.flatMap { sub -> [PatchGripView] in
            (sub as? PatchGripView).map { [$0] } ?? descendants(of: sub)
        }
    }

    func testAPatchDraggedFromOneOpenWorkspaceOntoAnotherIsCopiedNotMoved() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        let scA = wcA.settingsWindow
        scA.tabs.selectTabViewItem(withIdentifier: "audio")
        await assertEventually("rows drawn") { !scA.patchEditButtons.isEmpty }
        let grip = try XCTUnwrap(descendants(of: scA.patchGrid).first)
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
        board.clearContents()
        board.writeObjects([try dragItem(of: grip)])
        XCTAssertNotNil(board.data(forType: .openLabPatch), "carried directly between the windows")
        let before = patchNames(b).count
        XCTAssertTrue(try XCTUnwrap(wcB.settingsWindow.patchDrops[.audio]).accept(board))
        await wcB.settingsWindow.edits.answered()
        XCTAssertEqual(patchNames(b).count, before + 1)
        XCTAssertEqual(patchNames(a).count, 1, "the source keeps it")
        XCTAssertEqual(a.store.document?.dirty, false)
    }

    func testShowModeRefusesImportAndThePatchDropButExportStillWorks() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        let url = try await export(wcA)
        let sc = wcB.settingsWindow
        sc.tabs.selectTabViewItem(withIdentifier: "audio")
        await assertEventually("rows drawn") { !sc.patchEditButtons.isEmpty }
        let grip = try XCTUnwrap(
            descendants(of: wcA.settingsWindow.patchGrid).first ?? descendants(of: sc.patchGrid).first)
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
        board.clearContents()
        board.writeObjects([try dragItem(of: grip)])
        guard case .success = await b.store.setShowMode(true).value else { return XCTFail("show mode") }
        let patches = patchNames(b).count
        sc.chooseImportFile = { url }
        sc.importButton.performClick(nil)
        XCTAssertEqual(sc.model.message, loc("settings.transfer.showMode"))
        XCTAssertNil(sc.importSheet)
        await sc.beginImport(.file(url)).value
        XCTAssertNil(sc.importSheet)
        XCTAssertTrue(try XCTUnwrap(sc.patchDrops[.audio]).accept(board))
        await sc.edits.answered()
        XCTAssertEqual(patchNames(b).count, patches, "the drop was refused")
        XCTAssertEqual(sc.model.message, loc("settings.transfer.showMode"))
        // Export changes nothing, so it still works.
        let out = tempURL("show.openlabsettings")
        sc.chooseExportFile = { _ in out }
        sc.exportButton.performClick(nil)
        await assertEventually("exported in Show Mode") { FileManager.default.fileExists(atPath: out.path) }
        _ = a
    }

    func testNarrowWindowInLightAndDarkModeShowsTheFooterButtonsAndTheSheetWithoutClipping() async throws {
        let (_, wc) = try await newWorkspace()
        let sc = wc.settingsWindow
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        for name in [NSAppearance.Name.aqua, .darkAqua] {
            window.appearance = NSAppearance(named: name)
            window.contentView?.layoutSubtreeIfNeeded()
            let bounds = try XCTUnwrap(window.contentView?.bounds)
            let done = sc.doneButton.convert(sc.doneButton.bounds, to: window.contentView)
            for button in [sc.importButton, sc.exportButton] {
                let frame = button.convert(button.bounds, to: window.contentView)
                XCTAssertTrue(bounds.contains(frame), "\(name.rawValue): \(frame) in \(bounds)")
                XCTAssertGreaterThanOrEqual(button.frame.width, button.intrinsicContentSize.width - 1)
                XCTAssertFalse(frame.intersects(done))
            }
            let exportFrame = sc.exportButton.convert(sc.exportButton.bounds, to: window.contentView)
            let importFrame = sc.importButton.convert(sc.importButton.bounds, to: window.contentView)
            XCTAssertFalse(exportFrame.intersects(importFrame))
        }
        // The checklist sheet lays its rows out whole.
        sc.chooseImportFile = { nil }
        await sc.beginImport(.defaults).value
        let sheet = try XCTUnwrap(sc.importSheet)
        for name in [NSAppearance.Name.aqua, .darkAqua] {
            sheet.window.appearance = NSAppearance(named: name)
            sheet.window.contentView?.layoutSubtreeIfNeeded()
            let bounds = try XCTUnwrap(sheet.window.contentView?.bounds)
            for button in [sheet.importButton, sheet.cancelButton] {
                XCTAssertTrue(bounds.contains(button.convert(button.bounds, to: sheet.window.contentView)))
            }
            XCTAssertGreaterThanOrEqual(
                sheet.table.frame.height, CGFloat(sheet.groups.count) * sheet.table.rowHeight - 1)
        }
    }

    // MARK: Video outputs

    /// An engine with two virtual displays, so a new workspace has an output route on each and a
    /// stage on the first.
    private func displayEngine() async throws -> TestEngine {
        let e = try await TestEngine.start(displays: "V1:1920x1080,V2:1280x720")
        addTeardownBlock { @MainActor in e.stop() }
        return e
    }

    private func routeNames(_ rig: Rig) -> [String] {
        (rig.store.model?.routes ?? []).map { $0.raw["name"]?.stringValue ?? "" }
    }

    private func stageNames(_ rig: Rig) -> [String] {
        (rig.store.model?.stages ?? []).map { $0.raw["name"]?.stringValue ?? "" }
    }

    private func uuid() -> String { UUID().uuidString.lowercased() }

    /// Video stages and output routes join the settings file with the show file's own limits: a file with
    /// too many, a size or turn out of range, a region outside its stage or a display choice that is not
    /// one is cut down with a warning and the rest comes in; a display this Mac lacks is kept as chosen and
    /// the route is shown as unavailable, never moved to another display (QLab 5 manual p. 99).
    func testVideoOutputsAndTheirDisplaysAreExportedAndImportedWithTheSameChecksAndAMissingDisplayStaysUnavailable()
        async throws
    {
        let e = try await displayEngine()
        let (a, wcA) = try await newWorkspace(on: e)
        let (b, wcB) = try await newWorkspace(on: e)
        await assertEventually("a route and a stage in each") {
            !(a.store.model?.routes.isEmpty ?? true) && !(b.store.model?.routes.isEmpty ?? true)
                && !(a.store.model?.stages.isEmpty ?? true)
        }
        func ok(_ command: Command, _ what: String) async {
            guard case .success = await a.store.send(command: command) else { return XCTFail(what) }
        }
        if a.store.model?.routes.count == 1 {
            await ok(
                .addRoute(id: ModelID(uuid()), name: "Output 2", width: 1280, height: 720, index: 1), "second route")
        }
        let first = try XCTUnwrap(a.store.model?.routes.first?.id)
        let second = try XCTUnwrap(a.store.model?.routes.last?.id)
        let stage = try XCTUnwrap(a.store.model?.stages.first?.id)
        for (route, display) in [(first, "V1"), (second, "V2")] {
            guard case .success = await a.store.setRouteDisplay(route, display: display) else {
                return XCTFail("display")
            }
        }
        await ok(.setRoute(second, .object(["type": .string("name"), "value": .string("Back wall")])), "rename")
        await ok(.setRoute(second, .object(["type": .string("rotation"), "value": .int(90)])), "turn")
        await ok(.setStage(stage, .object(["type": .string("name"), "value": .string("Main stage")])), "stage name")
        await ok(
            .addStage(
                id: ModelID(uuid()), name: "Side", width: 1280, height: 720, index: 1, route: second,
                region: ModelID(uuid())), "add stage")
        let url = try await export(wcA, as: "Video.openlabsettings")
        let text = try String(contentsOf: url, encoding: .utf8)
        let json = try XCTUnwrap(JSONValue.parse(text))
        XCTAssertEqual(json["routes"]?.arrayValue?.count, 2)
        XCTAssertEqual(json["stages"]?.arrayValue?.count, 2)
        XCTAssertEqual(json["route_displays"]?.objectValue?.count, 2, "each route's display on this Mac travels")
        XCTAssertFalse(text.contains("\"mask\""), "a mask is media: it stays")
        XCTAssertFalse(text.contains("\"cues\""))
        // The Mac that exported it had the second route on a display this one lacks.
        var root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        var displays = try XCTUnwrap(root["route_displays"] as? [String: Any])
        displays[second.raw] = ["display": "ghost-display", "name": "Projector 3", "width": 1920, "height": 1080]
        root["route_displays"] = displays
        let far = tempURL("far-video.openlabsettings")
        try JSONSerialization.data(withJSONObject: root).write(to: far)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(far, into: sc)
        XCTAssertTrue(sheet.groups.contains(.video))
        let row = try XCTUnwrap(sheet.groups.firstIndex(of: .video))
        sheet.toggle(row: row)
        XCTAssertEqual(sheet.ticked, [.video], "only the video group is ticked")
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(routeNames(b), routeNames(a))
        XCTAssertEqual(stageNames(b), ["Main stage", "Side"])
        XCTAssertEqual(b.store.model?.routes.last?.raw["rotation"]?.doubleValue, 90)
        XCTAssertEqual(b.store.model?.stages.last?.raw["regions"]?.arrayValue?.first?["route"]?.stringValue, second.raw)
        // The pages show them, and the route on the missing display is unavailable.
        XCTAssertEqual(sc.model.message, String(format: loc("settings.transfer.unavailable.display"), 1))
        await assertEventually("the missing display is kept") {
            b.store.videoOutputs.route(second)?.mapping?.display == "ghost-display"
        }
        // Nothing has played yet, so nothing draws on it: hidden, never shown on another display.
        await assertEventually("the route is not shown anywhere") {
            await b.store.refreshVideoOutputs()
            let state = b.store.videoOutputs.route(second)?.state?.state
            return state != nil && state != "shown"
        }
        XCTAssertEqual(b.store.videoOutputs.route(second)?.mapping?.name, "Projector 3")
        XCTAssertNotEqual(b.store.videoOutputs.route(first)?.state?.state, "display_missing")
        XCTAssertEqual(sc.model.message, String(format: loc("settings.transfer.unavailable.display"), 1))
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        await assertEventually("the routing page names the display it lacks") {
            sc.videoRoutingPane.displayPopups.last?.titleOfSelectedItem?.contains("Projector 3") == true
        }
        // One undo step takes the whole import back.
        guard case .success = await b.store.undo() else { return XCTFail("undo") }
        XCTAssertEqual(stageNames(b).count, 1)
        // Read checks: the caps, the ranges and the shapes the show file holds.
        let bad = tempURL("bad-video.openlabsettings")
        let routes: [JSONValue] = (0..<70).map { n in
            .object(["id": .string(uuid()), "name": .string("R\(n)"), "width": .int(100), "height": .int(100)])
        }
        let goodRoute = try XCTUnwrap(routes.first)
        let goodId = try XCTUnwrap(goodRoute["id"]?.stringValue)
        let ghost = uuid()
        let regions: [JSONValue] = (0..<20).map { n in
            .object([
                "id": .string(uuid()), "route": .string(n == 1 ? ghost : goodId), "x": .int(0), "y": .int(0),
                "width": .int(n == 2 ? 5000 : 100), "height": .int(100),
            ])
        }
        let stages: [JSONValue] = [
            .object([
                "id": .string(uuid()), "name": .string("Fine"), "width": .int(800), "height": .int(600),
                "regions": .array(regions),
            ]),
            .object(["id": .string(uuid()), "name": .string("Huge"), "width": .int(20000), "height": .int(600)]),
        ]
        let body: JSONValue = .object([
            "openlab_settings": .int(1), "settings": .object([:]),
            "routes": .array(
                routes + [
                    .object(["id": .string(uuid()), "name": .string("Wide"), "width": .int(40000), "height": .int(100)]
                    ),
                    .object([
                        "id": .string(uuid()), "name": .string("Turned"), "width": .int(100), "height": .int(100),
                        "rotation": .int(45),
                    ]),
                ]),
            "stages": .array(stages),
            "route_displays": .object([
                goodId: .object(["display": .string("x"), "name": .string(""), "width": .int(10), "height": .int(10)])
            ]),
        ])
        try JSONEncoder().encode(body).write(to: bad)
        guard case .success(let file) = SettingsFile.read(try Data(contentsOf: bad)) else { return XCTFail("read") }
        XCTAssertEqual(file.routes?.count, SettingsFile.maxRoutes, "at most 64 routes")
        XCTAssertEqual(file.stages?.count, 1, "the stage of 20000 pixels is out of range")
        XCTAssertEqual(file.stages?.first?["regions"]?.arrayValue?.count, SettingsFile.maxRegions, "16 at most")
        let kept = file.stages?.first?["regions"]?.arrayValue ?? []
        XCTAssertFalse(kept.contains { $0["width"]?.doubleValue == 5000 }, "a region outside its stage is dropped")
        XCTAssertEqual(kept.filter { $0["route"] == nil }.count, 1, "a route the file lacks is cleared")
        XCTAssertTrue(file.routeDisplays.isEmpty, "a display choice that is not one is not taken")
        XCTAssertTrue(
            file.warnings.contains {
                $0.contains("rotation") || $0.contains("routes[70]") || $0.contains("routes[71]")
            }, "\(file.warnings)")
        // What did come in is accepted by the engine as it is, whole or not at all.
        let sheet2 = try await importFile(bad, into: sc)
        sheet2.toggle(row: try XCTUnwrap(sheet2.groups.firstIndex(of: .video)))
        sheet2.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(sc.model.message, nil, "the engine took the whole import")
        XCTAssertEqual(b.store.model?.routes.count, 64)
        XCTAssertEqual(stageNames(b), ["Fine"])
    }

    /// A stage or output route row dragged to a Finder folder is a patch file; dropped on another workspace's
    /// matching Video page it adds the row there (twice: a second row with a distinct name); a stage's regions
    /// come without routes, a route's display comes with it, and the source keeps its row.
    func testAVideoOutputRowDraggedToAFolderIsAFileAndDroppedOnAnotherWorkspacesPageAddsItTwiceWithDistinctNames()
        async throws
    {
        let e = try await displayEngine()
        let (a, wcA) = try await newWorkspace(on: e)
        let (b, wcB) = try await newWorkspace(on: e)
        let scA = wcA.settingsWindow
        let scB = wcB.settingsWindow
        await assertEventually("rows drawn") {
            let routes = a.store.model?.routes.count ?? 0
            return routes > 0 && scA.videoRoutingPane.removeButtons.count == routes
                && scA.videoPane.removeButtons.count == a.store.model?.stages.count
        }
        func grips(_ pane: VideoSettingsPane) -> [PatchGripView] { descendants(of: pane.grid) }
        func board(_ grip: PatchGripView) throws -> NSPasteboard {
            let item = try dragItem(of: grip)
            let url = try XCTUnwrap(item.string(forType: .fileURL).flatMap(URL.init(string:)))
            XCTAssertEqual(url.pathExtension, SettingsFile.patchExtension)
            XCTAssertTrue(FileManager.default.fileExists(atPath: url.path))
            let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
            board.clearContents()
            board.writeObjects([url as NSURL])
            return board
        }
        // A route, with the display it is shown on here. A workspace made before the stage host
        // listed its displays gets its Output 1's display when the list comes, and the engine
        // pushes where routes are at most every 100 ms of its clock, which moves only on `advance`.
        await assertEventually("the source route is on a display") {
            try? await e.advance(seconds: 0.05)
            return a.store.videoOutputs.routes.last?.mapping?.display != nil
        }
        let shownOn = a.store.videoOutputs.routes.last?.mapping?.display
        let routeGrip = try XCTUnwrap(grips(scA.videoRoutingPane).last)
        let routeBoard = try board(routeGrip)
        let routeDrop = try XCTUnwrap(scB.patchDrops[.route])
        let before = routeNames(b)
        let source = routeNames(a)
        XCTAssertTrue(routeDrop.accept(routeBoard))
        await scB.edits.answered()
        XCTAssertTrue(routeDrop.accept(routeBoard))
        await scB.edits.answered()
        let names = routeNames(b)
        XCTAssertEqual(names.count, before.count + 2)
        XCTAssertEqual(Set(names).count, names.count, "distinct names: \(names)")
        let added = try XCTUnwrap(b.store.model?.routes.last?.id)
        await assertEventually("the dropped route is shown on the display it was on") {
            try? await e.advance(seconds: 0.05)
            return b.store.videoOutputs.route(added)?.mapping?.display == shownOn
        }
        XCTAssertEqual(routeNames(a), source, "the source keeps its routes")
        // A stage arrives with its regions on routes of no workspace's: none.
        let stageBoard = try board(try XCTUnwrap(grips(scA.videoPane).first))
        XCTAssertTrue(try XCTUnwrap(scB.patchDrops[.stage]).accept(stageBoard))
        await scB.edits.answered()
        XCTAssertEqual(stageNames(b).count, 2)
        let dropped = try XCTUnwrap(b.store.model?.stages.last?.raw["regions"]?.arrayValue)
        XCTAssertFalse(dropped.isEmpty)
        XCTAssertTrue(dropped.allSatisfy { $0["route"] == nil })
        let ids = (b.store.model?.stages ?? []).flatMap { $0.raw["regions"]?.arrayValue ?? [] }.compactMap {
            $0["id"]?.stringValue
        }
        XCTAssertEqual(Set(ids).count, ids.count, "region ids stay unique")
        XCTAssertEqual(stageNames(a).count, 1)
        // Each page takes only its own kind, and Show Mode refuses the drop.
        XCTAssertFalse(try XCTUnwrap(scB.patchDrops[.audio]).accept(routeBoard))
        XCTAssertEqual(scB.model.message, loc("settings.transfer.dropWrongPage"))
        guard case .success = await b.store.setShowMode(true).value else { return XCTFail("show mode") }
        XCTAssertTrue(routeDrop.accept(routeBoard))
        await scB.edits.answered()
        XCTAssertEqual(routeNames(b).count, names.count, "refused in Show Mode")
        XCTAssertEqual(scB.model.message, loc("settings.transfer.showMode"))
    }

    // MARK: Groups added after the first version of the file

    /// General carries the autosave and backup switches and where new active cues show.
    func testGeneralCarriesTheAutosaveAndBackupSwitchesAndActiveCuesOrder() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        try await send(a, .setSwitch(.autosave, false))
        try await send(a, .setSwitch(.rotateBackups, false))
        try await send(a, .setSwitch(.activeCuesNewestTop, true))
        try await importOnly(.general, from: wcA, into: wcB)
        let settings = b.store.model?.settings
        XCTAssertEqual(settings?["autosave"], .bool(false))
        XCTAssertEqual(settings?["rotate_backups"], .bool(false))
        XCTAssertEqual(settings?["active_cues_newest_top"], .bool(true))
        XCTAssertEqual(settings?["backup_automatically"], .bool(true), "unchanged where the file has the same")
    }

    /// The custom OSC addresses (Controls) come in as the file has them: an address the file moves to
    /// another action is taken off the old one first, and one the file lacks is cleared.
    func testControlsOscAddressesReplaceTheWorkspacesOwnIncludingOnesThatTradePlaces() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        try await send(a, .setOscControl(.go, "/desk/go"))
        try await send(b, .setOscControl(.pauseAll, "/desk/go"))
        try await send(b, .setOscControl(.panicAll, "/desk/panic"))
        try await importOnly(.oscControls, from: wcA, into: wcB)
        let model = WorkspaceSettingsModel(store: b.store)
        XCTAssertEqual(model.oscControls, [.go: "/desk/go"])
        guard case .success = await b.store.undo() else { return XCTFail("undo") }
        XCTAssertEqual(model.oscControls, [.pauseAll: "/desk/go", .panicAll: "/desk/panic"], "one undo step")
    }

    /// The Audition page comes in as the file has it, the defaults too; a row that names a patch this
    /// workspace does not have goes nowhere, never to the show's output, and the footer says so.
    func testAuditionOutputsComeInAndOneWhosePatchIsNotHereGoesNowhere() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        let far = try XCTUnwrap(a.store.model?.patches.first?.id)
        try await send(a, .setAudition(.audio, .patch(far)))
        try await send(a, .setAudition(.video, .none))
        try await send(b, .setAudition(.midi, .unchanged))
        let url = try await export(wcA)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        sheet.toggle(row: try XCTUnwrap(sheet.groups.firstIndex(of: .audition)))
        sheet.importButton.performClick(nil)
        await sc.edits.answered()
        let now = AuditionOutputs(json: b.store.model?.settings["audition"])
        XCTAssertEqual(now[.audio], AuditionValue.none)
        XCTAssertEqual(now[.video], AuditionValue.none)
        XCTAssertEqual(now[.midi], AuditionValue.none, "the file's default replaces it")
        XCTAssertEqual(sc.model.message, String(format: loc("settings.transfer.auditionsSilenced"), 1))
        guard case .success = await b.store.undo() else { return XCTFail("undo") }
        XCTAssertEqual(AuditionOutputs(json: b.store.model?.settings["audition"])[.midi], .unchanged, "one step")

        // With the Audio group its patch comes along, so the row keeps it.
        let both = try await importFile(url, into: sc)
        for group in [SettingsGroup.audio, .audition] {
            both.toggle(row: try XCTUnwrap(both.groups.firstIndex(of: group)))
        }
        both.importButton.performClick(nil)
        await sc.edits.answered()
        XCTAssertEqual(AuditionOutputs(json: b.store.model?.settings["audition"])[.audio], .patch(far))
    }

    /// The cue templates come in as the file has them; a type the file has none of goes back to the
    /// built-in default.
    func testCueTemplatesComeInAndATypeTheFileLacksGoesBackToTheBuiltInDefault() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        func template(_ rig: Rig, _ type: String, name: String) throws -> JSONValue {
            var t = try XCTUnwrap(CueTemplates.shownJSON(type, in: rig.store.model!))
            t.set("name", .string(name))
            return t
        }
        try await send(a, CueTemplates.setCommand("memo", try template(a, "memo", name: "Note")))
        try await send(b, CueTemplates.setCommand("wait", try template(b, "wait", name: "Hold")))
        try await importOnly(.templates, from: wcA, into: wcB)
        let model = try XCTUnwrap(b.store.model)
        XCTAssertEqual(CueTemplates.stored("memo", in: model)?["name"], .string("Note"))
        XCTAssertNil(CueTemplates.stored("wait", in: model), "back to the built-in default")
    }

    /// The OSC group carries the workspace's OSC and plain-text ports; the page shows them and the
    /// workspace answers there.
    func testTheOscGroupCarriesTheWorkspacesOscAndPlainTextPorts() async throws {
        let e = try await TestEngine.start(osc: true)
        addTeardownBlock { @MainActor in e.stop() }
        let (a, wcA) = try await newWorkspace(on: e)
        let (b, wcB) = try await newWorkspace(on: e)
        let osc = freeOscPort()
        let text = freeOscPort()
        try await send(a, .setOscPort(osc))
        try await send(a, .setOscTextPort(text))
        try await importOnly(.osc, from: wcA, into: wcB)
        XCTAssertEqual(b.store.model?.settings["osc_port"]?.doubleValue, Double(osc))
        XCTAssertEqual(b.store.model?.settings["osc_text_port"]?.doubleValue, Double(text))
        let sc = wcB.settingsWindow
        sc.show(page: .osc)
        sc.redraw()
        XCTAssertEqual(sc.oscPortField.stringValue, String(osc))
        XCTAssertEqual(sc.oscTextPortField.stringValue, String(text))
        // A moves off the port, so B is the one that answers there.
        try await send(a, .setOscPort(freeOscPort()))
        await assertEventually("the workspace answers on the imported port") {
            try? await b.advance(0.02)
            return OscTcpClient(port: osc) != nil
        }
    }

    /// Reading checks the new keys before the engine does: a port out of range, a plain-text port the
    /// same as the OSC port, an address of the wrong form or repeated, an unknown action, and a template
    /// that is not a cue of its type or has a number are each left out and named.
    func testReadingDropsBadPortsAddressesAndTemplatesWithAWarning() throws {
        let body = #"""
            {"openlab_settings": 1, "settings": {
              "osc_port": 0, "osc_text_port": 70000,
              "osc_controls": {"go": "/a/go", "pause_all": "/a/go", "panic_all": "no slash",
                               "reset_all": "/a b", "fly": "/fly", "load_selected": "/a//b"},
              "cue_templates": {"memo": {"id": "x", "name": "M", "kind": {"type": "memo"}},
                                "wait": {"id": "y", "number": "4", "kind": {"type": "wait"}},
                                "fade": {"id": "z", "kind": {"type": "memo"}},
                                "dance": {"id": "w", "kind": {"type": "dance"}}}}}
            """#
        guard case .success(let file) = SettingsFile.read(Data(body.utf8)) else { return XCTFail("read") }
        XCTAssertNil(file.settings["osc_port"])
        XCTAssertNil(file.settings["osc_text_port"])
        XCTAssertEqual(file.settings["osc_controls"], .object(["go": .string("/a/go")]))
        XCTAssertEqual(file.settings["cue_templates"]?.objectValue?.keys.sorted(), ["memo"])
        for name in [
            "osc_port", "osc_text_port", "osc_controls.pause_all", "osc_controls.panic_all", "osc_controls.reset_all",
            "osc_controls.fly", "osc_controls.load_selected", "cue_templates.wait", "cue_templates.fade",
            "cue_templates.dance",
        ] {
            XCTAssertTrue(file.warnings.contains { $0.contains(name) }, "\(name) named: \(file.warnings)")
        }
        XCTAssertEqual(file.groups, [.oscControls, .templates])
        let same = #"{"openlab_settings": 1, "settings": {"osc_port": 53100, "osc_text_port": 53100}}"#
        guard case .success(let clash) = SettingsFile.read(Data(same.utf8)) else { return XCTFail("read") }
        XCTAssertEqual(clash.settings["osc_port"], .int(53100))
        XCTAssertNil(clash.settings["osc_text_port"], "one port cannot take both")
    }
}
