// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// Workspace settings import and export, and patches dragged between workspaces: driven as the
/// operator drives them (the footer's buttons, the checklist's keys, a patch row's handle and a drop
/// on a page) against the real engine, and read from the model and the controls. Each flow of the
/// feature has a test named after it. Shares the engine of `WorkspaceSettingsTests`.
extension WorkspaceSettingsTests {
    private func newWorkspace(named name: String? = nil) async throws -> (Rig, WorkspaceWindowController) {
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
        guard case .success = await a.store.send(command: .setNetworkPatch(a.store.model!.networkPatches[0].id, "name", .string("Console")))
        else { return XCTFail("rename") }
        let url = try await export(wcA)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        XCTAssertEqual(sheet.groups, [.general, .keys, .audio, .network, .osc])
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

    func testChecklistKeysMoveTickAllAndNoneAndOnlyTickedGroupsChange() async throws {
        let (a, wcA) = try await newWorkspace()
        let (b, wcB) = try await newWorkspace()
        await set(a, "panic_duration", 7)
        guard case .success = await a.store.send(command: .setNetworkPatch(a.store.model!.networkPatches[0].id, "name", .string("Console")))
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
        XCTAssertEqual(sheet.ticked.count, 5)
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
        XCTAssertTrue(titles.contains(String(format: loc("settings.transfer.workspaceItem"), "Main Stage")), "\(titles)")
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
        guard case .success = await rig.store.send(command: .setSwitch(.lockPlayhead, false)) else { return XCTFail("switch") }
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
        guard case .success = await a.store.send(command: .setNetworkPatch(a.store.model!.networkPatches[0].id, "name", .string("Console")))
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
        XCTAssertTrue(sheet.window.contentView?.subviews.flatMap(\.subviews).contains {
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
        keys.set("stop_all", keys["go"] ?? .null)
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
            try XCTUnwrap(a.store.model), mappings: [patch.raw: PatchMapping(device: "Studio Interface 99", channels: [0, 1])])
        try file.encoded().write(to: url)
        let sc = wcB.settingsWindow
        let sheet = try await importFile(url, into: sc)
        let notes = sheet.table.numberOfRows
        XCTAssertEqual(notes, 5)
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
        XCTAssertEqual(sc.model.problem(of: row), .deviceMissing("Studio Interface 99"), "unavailable, never another device")
        XCTAssertEqual(sc.model.message, String(format: loc("settings.transfer.unavailable"), 1))
        _ = (a, b)
    }

    func testAPatchRowDraggedToAFolderIsAFileAndDroppedOnAnotherWorkspacesPageAddsItTwiceWithDistinctNames() async throws {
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
        let item = try XCTUnwrap(grip.pasteboardItem())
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
        let netItem = try XCTUnwrap(netGrip.pasteboardItem())
        let netBoard = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
        netBoard.clearContents()
        netBoard.writeObjects([netItem])
        XCTAssertTrue(try XCTUnwrap(scB.patchDrops[.network]).accept(netBoard))
        await scB.edits.answered()
        XCTAssertEqual(networkNames(b), ["Network 1", "Network 1 2"])
        XCTAssertEqual(networkNames(a), ["Network 1"])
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
        board.writeObjects([try XCTUnwrap(grip.pasteboardItem())])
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
        let grip = try XCTUnwrap(descendants(of: wcA.settingsWindow.patchGrid).first ?? descendants(of: sc.patchGrid).first)
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-" + UUID().uuidString))
        board.clearContents()
        board.writeObjects([try XCTUnwrap(grip.pasteboardItem())])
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
            XCTAssertGreaterThanOrEqual(sheet.table.frame.height, CGFloat(sheet.groups.count) * sheet.table.rowHeight - 1)
        }
    }
}
