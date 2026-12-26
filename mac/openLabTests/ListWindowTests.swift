// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// CL-07, UI-03: a cue list in a window of its own, and the list's row size, against the real engine
/// with the app's controller. Each test is one acceptance flow: the sidebar's button or the list menu,
/// GO or an edit in one window, and what the other window then draws.
@MainActor
class ListWindowHarness: XCTestCase {
    var app: AppController!
    var real: TestEngine!
    var alerts: ScriptedAlerts!
    var keyDoc: ModelID?
    var keyWindowOverride: NSWindow?
    var saveURL: URL?
    var openURL: URL?
    /// Every message the app sends goes through it to the real engine.
    let wire = WireTap()
    let sessionScheduler = ManualScheduler()
    let quitScheduler = ManualScheduler()
    var infoURL: URL!

    /// The bundled test show the workspace opens on.
    var showName: String { "Demo" }

    /// Changes the copy of the test show (its folder) before it is opened; nothing by default.
    func editShow(_ folder: URL) throws {}

    let list: ModelID = "00000000-0000-0000-0000-000000000001"
    let intro: ModelID = "00000000-0000-0000-0000-00000000000a"
    let fade: ModelID = "00000000-0000-0000-0000-00000000000b"
    let group: ModelID = "00000000-0000-0000-0000-000000000020"

    override func setUp() async throws {
        real = try await TestEngine.start()
        let real = real!
        infoURL = real.infoURL
        NotesKeeper.folder = real.folder.appendingPathComponent("kept-notes", isDirectory: true)
        let scratch = try await real.open("Second")
        _ = await real.app.send({ .close(id: $0, doc: scratch, discardChanges: true) })
        _ = try await real.open(showName, edit: { [unowned self] in try editShow($0) })
        let session = EngineSession(
            transport: wire,
            infoProvider: { [unowned self] in EngineConnectionInfo.load(from: infoURL) }, scheduler: sessionScheduler)
        app = AppController(session: session, scheduler: quitScheduler)
        alerts = ScriptedAlerts()
        app.alerts = alerts
        app.recentURLs = { [] }
        app.recentExists = { _ in true }
        app.recentChecker.run = { _, work, deliver in deliver(work()) }
        app.keyWindow = { [unowned self] in keyWindowOverride ?? keyDoc.flatMap { app.windows[$0]?.window } }
        app.pickSaveURL = { [unowned self] _, _ in saveURL.map { SaveTarget(url: $0) } }
        app.pickOpenURL = { [unowned self] in openURL }
        session.start()
        await assertEventually { app.windows.count == 1 && session.stores.values.allSatisfy { $0.model != nil } }
    }

    override func tearDown() async throws {
        keyWindowOverride = nil
        app?.closeAllWindows()
        app = nil
        real?.stopInBackground()
        for window in NSApp.windows where window.isVisible { window.close() }
    }

    var wc: WorkspaceWindowController { openWindow(app?.windows.values.first) }
    var store: WorkspaceStore { wc.store }

    /// A new list named `name` holding one Memo cue, and the list's id.
    func addList(_ name: String) async throws -> ModelID {
        let id = ModelID(UUID().uuidString.lowercased())
        guard case .success = await store.send(command: .addCueList(id: id, name: name, index: 1)) else {
            XCTFail("add list")
            return id
        }
        await assertEventually { self.store.model?.cueLists.contains { $0.id == id } == true }
        return id
    }

    /// Plays the clock on until `done`: a press sends its GO a moment later, after an advance made at once.
    func advanceUntil(
        _ what: String, file: StaticString = #filePath, line: UInt = #line, _ done: @escaping () -> Bool
    ) async {
        await assertEventually(what, file: file, line: line) {
            try? await self.real.advance(seconds: 0.05)
            return done()
        }
    }

    /// Clicks the sidebar's Open in New Window button as the user does, with `id` the list shown.
    @discardableResult
    func openFromSidebar(_ id: ModelID) async throws -> ListWindowController {
        wc.sidebar.view.layoutSubtreeIfNeeded()
        wc.cueList.showList(id)
        XCTAssertTrue(wc.sidebar.openInWindowButton.isEnabled)
        wc.sidebar.openInWindowButton.performClick(nil)
        return try XCTUnwrap(wc.listWindows.first { $0.cueList.listID == id })
    }

    func nameText(_ vc: CueListViewController, _ id: ModelID) throws -> String? {
        let row = vc.outlineView.row(forItem: try XCTUnwrap(vc.node(id)))
        let column = vc.outlineView.column(withIdentifier: NSUserInterfaceItemIdentifier("name"))
        let cell = vc.outlineView.view(atColumn: column, row: row, makeIfNecessary: true) as? CueCell
        return cell?.label.stringValue
    }

}

/// CL-07, UI-03: the list window's acceptance flows on `ListWindowHarness`.
@MainActor
final class ListWindowTests: ListWindowHarness {
    // MARK: Opening

    /// Checklist: a list is picked in the sidebar → its open-in-window button → a second window shows that
    /// list with its own selection; the first window is unchanged.
    func testAListPickedInTheSidebarOpensInASecondWindowWithItsOwnSelection() async throws {
        let first = wc.window
        wc.cueList.select([intro])
        let other = try await addList("Pre-show")
        wc.cueList.showList(list)
        let opened = try await openFromSidebar(list)
        XCTAssertEqual(wc.listWindows.count, 1)
        XCTAssertTrue(opened.window?.isVisible == true, "a second window is up")
        XCTAssertNotIdentical(opened.window, first)
        XCTAssertEqual(opened.cueList.listID, list)
        XCTAssertTrue(opened.window?.title.contains("Main") == true, "titled with the list it shows")
        XCTAssertNotIdentical(opened.cueList.view, wc.cueList.view, "its own list view and scroll position")
        opened.cueList.select([fade])
        XCTAssertEqual(opened.cueList.selectedIDs(), [fade])
        XCTAssertEqual(wc.cueList.selectedIDs(), [intro], "the first window keeps its selection")
        XCTAssertEqual(wc.cueList.listID, list, "and its list")
        XCTAssertTrue(wc.window?.isVisible == true)
        // The footer's menu chooses which list the window shows, and nothing else.
        XCTAssertEqual(opened.picker.itemTitles, ["Main", "Pre-show"])
        opened.picker.selectItem(at: 1)
        _ = opened.picker.target?.perform(opened.picker.action, with: opened.picker)
        XCTAssertEqual(opened.cueList.listID, other)
        XCTAssertEqual(wc.cueList.listID, list, "choosing a list in the second window leaves the first")
    }

    /// An empty list in a window of its own says so without pointing at a toolbar the window does not have.
    func testAnEmptyListInItsOwnWindowSaysSoWithoutNamingAToolbar() async throws {
        let empty = try await addList("Empty")
        let opened = try XCTUnwrap(wc.openListWindow(empty))
        await assertEventually { opened.cueList.listID == empty && opened.cueList.roots.isEmpty }
        let label = try XCTUnwrap(opened.cueList.emptyLabel)
        XCTAssertFalse(label.isHidden)
        XCTAssertEqual(label.stringValue, loc("cuelist.empty.window"))
        XCTAssertFalse(label.stringValue.contains("toolbar"))
        XCTAssertEqual(wc.cueList.emptyLabel?.stringValue, loc("cuelist.empty"), "the main window keeps its own")
    }

    /// Q1032: with the playhead locked to the selection (the default), a cue chosen in the second window
    /// moves its list's playhead, and the main window's selection follows the playhead there, as after GO.
    func testAChoiceInTheSecondWindowMovesThePlayheadAndTheMainWindowFollowsIt() async throws {
        let opened = try await openFromSidebar(list)
        wc.cueList.selectAsUser([intro])
        await assertEventually { self.store.engineHeads[self.list] == self.intro }
        opened.cueList.selectAsUser([fade])
        await assertEventually("the playhead went to the cue chosen") { self.store.engineHeads[self.list] == self.fade }
        await assertEventually("the main window followed") { self.wc.cueList.selectedIDs() == [self.fade] }
        XCTAssertEqual(opened.cueList.selectedIDs(), [fade])
        XCTAssertEqual(wc.inspector.selection, [fade])
    }

    /// At the large row size in a narrow list window (600 x 300) no time column is cut: each holds a whole
    /// time at that size ("00:00.00" whole, not "00:00..."), the time columns giving up only their margin.
    func testAtTheLargeRowSizeANarrowListWindowsTimesAreWhole() async throws {
        // A show saved at the large size: the window opens on it.
        guard case .success = await store.send(command: .setCueListRowSize(.large)) else { return XCTFail("size") }
        await assertEventually { self.wc.cueList.rowSize == .large }
        let opened = try await openFromSidebar(list)
        let window = try XCTUnwrap(opened.window)
        XCTAssertEqual(opened.cueList.rowSize, .large)
        window.contentView?.layoutSubtreeIfNeeded()
        window.setContentSize(NSSize(width: 600, height: 300))
        window.contentView?.layoutSubtreeIfNeeded()
        let vc = opened.cueList
        vc.outlineView.layoutSubtreeIfNeeded()
        let row = vc.outlineView.row(forItem: try XCTUnwrap(vc.node(intro)))
        for id in CueListViewController.timeColumns {
            let c = try XCTUnwrap(vc.outlineView.tableColumns.first { $0.identifier.rawValue == id })
            XCTAssertGreaterThanOrEqual(c.width, vc.timeLeast(of: c) - 0.5, "\(id) holds a whole time")
            let index = vc.outlineView.column(withIdentifier: c.identifier)
            let cell = try XCTUnwrap(vc.outlineView.view(atColumn: index, row: row, makeIfNecessary: true) as? CueCell)
            cell.layoutSubtreeIfNeeded()
            let text = cell.label.attributedStringValue
            XCTAssertGreaterThanOrEqual(
                cell.label.frame.width + 0.5, text.size().width, "\(id) draws \(text.string) whole")
        }
    }

    /// The same item in the list's right-click menu opens the window too (and one list is not opened twice).
    func testTheListMenuOpensTheListInAWindowToo() async throws {
        wc.sidebar.view.layoutSubtreeIfNeeded()
        let menu = NSMenu()
        wc.sidebar.prepareListMenu(menu, row: wc.sidebar.listTable.numberOfRows > 0 ? 0 : -1)
        let item = try XCTUnwrap(
            menu.items.first { $0.tag == SidebarViewController.ListMenuItem.openInWindow.rawValue })
        XCTAssertEqual(item.title, loc("sidebar.list.openInWindow"))
        XCTAssertTrue(item.isEnabled)
        _ = item.target?.perform(item.action, with: item)
        XCTAssertEqual(wc.listWindows.count, 1)
        XCTAssertEqual(wc.listWindows.first?.cueList.listID, list)
        // Asking again brings the same window forward.
        _ = item.target?.perform(item.action, with: item)
        XCTAssertEqual(wc.listWindows.count, 1)
    }

    // MARK: GO and edits

    /// Checklist: GO in either window (with that window's list) → both windows show the running cue and the
    /// moved playhead.
    func testGoInEitherWindowBothWindowsShowTheRunningCueAndTheMovedPlayhead() async throws {
        let opened = try await openFromSidebar(list)
        let doc = try XCTUnwrap(app.windows.keys.first)
        // GO with the second window key fires its list.
        keyWindowOverride = opened.window
        await app.perform(.go).value
        try await real.advance(seconds: 0.05)
        await assertEventually {
            self.store.cueStates[self.intro]?.state == .running && self.store.playheads[self.list] == self.fade
        }
        for vc in [wc.cueList, opened.cueList] {
            XCTAssertEqual(vc.displayState(intro).state, .running)
            XCTAssertTrue(vc.isPlayheadRow(fade), "the playhead is on the Fade in both windows")
        }
        await assertEventually("the selection follows the playhead in both windows") {
            self.wc.cueList.selectedIDs() == [self.fade] && opened.cueList.selectedIDs() == [self.fade]
        }
        // And GO with the main window key fires on: the Fade runs, the playhead leaves it in both.
        keyWindowOverride = nil
        keyDoc = doc
        await app.perform(.go).value
        try await real.advance(seconds: 0.05)
        await assertEventually {
            self.store.cueStates[self.fade]?.state != nil && self.store.cueStates[self.fade]?.state != .idle
        }
        XCTAssertFalse(wc.cueList.isPlayheadRow(fade))
        XCTAssertFalse(opened.cueList.isPlayheadRow(fade))
        let head = store.playheads[list]
        await assertEventually("and again in both windows") {
            self.wc.cueList.selectedIDs() == head.map { [$0] } ?? []
                && opened.cueList.selectedIDs() == head.map { [$0] } ?? []
        }
    }

    /// GO addresses the list of the window the key is in: a second list in a window of its own fires that
    /// list, and the main window's list stays where it was.
    func testGoInAListWindowFiresThatWindowsList() async throws {
        let other = try await addList("Pre-show")
        let opened = try XCTUnwrap(wc.openListWindow(other))
        let made = await opened.editor.add(.memo)
        let cue = try XCTUnwrap(made)
        await assertEventually { self.store.model?.cue(cue) != nil && opened.cueList.node(cue) != nil }
        keyWindowOverride = opened.window
        await app.perform(.go).value
        try await real.advance(seconds: 0.05)
        await assertEventually { self.store.played.contains(cue) }
        XCTAssertEqual(store.playheads[list], intro, "the main list did not move")
        XCTAssertFalse(store.played.contains(intro), "and fired nothing")
    }

    /// With a list window's list under GO, the GO area names it; the popped-out inspector's Space and the
    /// main window's GO button both fire what it names, not the list the main window shows.
    func testTheGoAreasListIsFiredFromTheInspectorsWindowAndTheGoButton() async throws {
        let other = try await addList("Second")
        let opened = try XCTUnwrap(wc.openListWindow(other))
        var made: [ModelID] = []
        for _ in 0..<3 {
            let cue = await opened.editor.add(.memo)
            made.append(try XCTUnwrap(cue))
        }
        await assertEventually { made.allSatisfy { opened.cueList.node($0) != nil } }
        // Each cue added stands by in its turn; then the operator chooses the first.
        await assertEventually("the last one added stands by") { self.store.engineHeads[other] == made[2] }
        opened.cueList.choose(made[0])
        await assertEventually("the one chosen stands by") { self.store.engineHeads[other] == made[0] }
        keyWindowOverride = opened.window
        wc.followKeyWindow(byPressAt: nil)
        XCTAssertEqual(wc.masthead.goList, "Second")
        XCTAssertTrue(opened.goLabel.isHidden, "its own window has nothing to say")

        wc.popOutInspector(present: false)
        keyWindowOverride = wc.inspectorWindow?.window
        app.perform(.go)
        await advanceUntil("Space in the inspector's window fires the list named") {
            self.store.played == [made[0]] && self.store.engineHeads[other] == made[1]
        }

        keyWindowOverride = opened.window
        XCTAssertEqual(wc.masthead.goList, "Second")
        wc.masthead.goButton.performClick(nil)
        await advanceUntil("the GO button fires the list named") {
            self.store.played == [made[0], made[1]] && self.store.engineHeads[other] == made[2]
        }
        XCTAssertEqual(store.playheads[list], intro, "the main list did not move")

        // Inspecting a cue of the main list from Warnings shows it and leaves GO where it is.
        wc.inspect(cue: intro, tab: nil)
        XCTAssertEqual(store.goList, other)
        // Coming to the main window is going to its list.
        keyWindowOverride = opened.window
        wc.followKeyWindow(byPressAt: nil)
        keyWindowOverride = wc.window
        wc.followKeyWindow(byPressAt: nil)
        XCTAssertEqual(store.goList, list)
        XCTAssertNil(wc.masthead.goList)
        XCTAssertFalse(opened.goLabel.isHidden)
    }

    /// Checklist: a cue is edited in one window → the other window's row redraws at once.
    func testACueEditedInOneWindowRedrawsTheOtherWindowsRow() async throws {
        let opened = try await openFromSidebar(list)
        let before = try nameText(wc.cueList, intro)
        XCTAssertNotEqual(before, "Opening")
        let done = await opened.editor.setCell("name", of: intro, text: "Opening")
        XCTAssertTrue(done)
        await assertEventually { (try? self.nameText(self.wc.cueList, self.intro)) == "Opening" }
        XCTAssertEqual(try nameText(opened.cueList, intro), "Opening", "the window it was made in")
        // And the other way round.
        let back = await wc.editor.setCell("name", of: intro, text: "Overture")
        XCTAssertTrue(back)
        await assertEventually { (try? self.nameText(opened.cueList, self.intro)) == "Overture" }
    }

    /// Edit > Paste Cue Properties with a list window key, and the item of that window's row menu: the
    /// sheet opens on the list window the command came from, not on the main window. Closing the list
    /// window with the sheet up cancels it, so the next one can open.
    func testPasteCuePropertiesFromAListWindowOpensItsSheetOnThatWindow() async throws {
        wc.cuePasteboard = NSPasteboard.withUniqueName()
        wc.pasteDefaults = try XCTUnwrap(UserDefaults(suiteName: "paste-\(UUID().uuidString)"))
        let opened = try await openFromSidebar(list)
        let copied = await wc.editor.copySelection(of: [intro])
        XCTAssertTrue(copied)
        opened.cueList.select([fade])
        keyWindowOverride = opened.window
        let delegate = AppDelegate()
        delegate.appController = app
        let item = try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items).first {
                $0.action == #selector(AppDelegate.pasteCueProperties(_:))
            })
        XCTAssertTrue(delegate.validateMenuItem(item), "the item is on")
        delegate.pasteCueProperties(item)
        await assertEventually("the sheet is on the list window") { opened.window?.attachedSheet != nil }
        XCTAssertNil(wc.window?.attachedSheet, "not on the main window")
        XCTAssertFalse(delegate.validateMenuItem(item), "off while the sheet is up")
        wc.pasteSheet?.cancel()
        await assertEventually { opened.window?.attachedSheet == nil && self.wc.pasteSheet == nil }
        // The list window's row menu.
        let menu = NSMenu()
        opened.cueList.prepareRowMenu(menu, row: opened.cueList.outlineView.row(forItem: opened.cueList.node(fade)))
        let row = try XCTUnwrap(menu.items.first { $0.title == loc("menu.edit.pasteProperties") })
        XCTAssertTrue(row.isEnabled)
        _ = row.target?.perform(row.action, with: row)
        await assertEventually("the row menu's sheet is on the list window") { opened.window?.attachedSheet != nil }
        XCTAssertNil(wc.window?.attachedSheet)
        opened.window?.close()
        XCTAssertNil(wc.pasteSheet, "closing the window cancelled its sheet")
        keyWindowOverride = nil
        keyDoc = app.windows.keys.first
        wc.cueList.select([fade])
        XCTAssertTrue(delegate.validateMenuItem(item), "the next paste can open")
    }

    // MARK: Closing and Show Mode

    /// Checklist: the second window is closed → the workspace stays open; closing the main window closes
    /// both and asks to save once.
    func testClosingTheSecondWindowKeepsTheWorkspaceAndClosingMainClosesBoth() async throws {
        let opened = try await openFromSidebar(list)
        let second = try XCTUnwrap(opened.window)
        second.close()
        XCTAssertTrue(wc.listWindows.isEmpty, "the main window forgot it")
        XCTAssertTrue(wc.window?.isVisible == true, "the workspace stays open")
        XCTAssertEqual(app.windows.count, 1)
        XCTAssertEqual(store.connectionState, .connected)
        // Open it again; the main window is closed with unsaved changes: one question, both windows go.
        let again = try await openFromSidebar(list)
        let againWindow = try XCTUnwrap(again.window)
        let mainWindow = try XCTUnwrap(wc.window)
        guard case .success = await store.send(command: .setProperty(fade, .notes("unsaved"))) else {
            return XCTFail("edit")
        }
        await assertEventually { self.store.document?.dirty == true }
        alerts.saveChoices = [.dontSave]
        let closed = await app.closeWorkspace(store)
        XCTAssertTrue(closed)
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("unsaved:") }.count, 1, "asked to save once")
        XCTAssertFalse(againWindow.isVisible)
        XCTAssertFalse(mainWindow.isVisible)
    }

    /// Checklist: Show Mode is entered → both windows show Show Mode.
    func testShowModeIsShownInBothWindows() async throws {
        let opened = try await openFromSidebar(list)
        XCTAssertTrue(opened.showModeLabel.isHidden)
        await wc.requestShowMode(true)
        await assertEventually { opened.isShowMode }
        XCTAssertFalse(opened.showModeLabel.isHidden, "the words SHOW MODE are in its footer")
        XCTAssertEqual(opened.showModeLabel.stringValue, "SHOW MODE")
        XCTAssertTrue(opened.cueList.isEditLocked, "no edits in Show Mode")
        XCTAssertTrue(opened.window?.title.hasSuffix("(Show Mode)") == true)
        XCTAssertTrue(wc.isShowMode)
        // A window opened while the workspace is in Show Mode starts in it.
        let preShow = try await addList("Pre-show")
        let later = try XCTUnwrap(wc.openListWindow(preShow))
        XCTAssertTrue(later.isShowMode)
        await wc.requestShowMode(false)
        await assertEventually { !opened.isShowMode && !later.isShowMode }
        XCTAssertTrue(opened.showModeLabel.isHidden)
        XCTAssertFalse(opened.cueList.isEditLocked)
    }

    /// Checklist: the show is reopened → only the main window comes back (window layout is per machine).
    func testReopeningTheShowBringsBackOnlyTheMainWindow() async throws {
        try await openFromSidebar(list)
        let path = try XCTUnwrap(store.document?.path)
        let url = URL(fileURLWithPath: path)
        // Saved first, so closing asks nothing.
        saveURL = url
        _ = await app.saveWorkspace(store)
        await assertEventually { self.store.document?.dirty == false }
        let closed = await app.closeWorkspace(store)
        XCTAssertTrue(closed)
        XCTAssertTrue(NSApp.windows.filter { $0.identifier?.rawValue == AX.listWindow && $0.isVisible }.isEmpty)
        await app.openWorkspace(url: url)
        await assertEventually { self.app.windows.count == 1 }
        XCTAssertTrue(wc.listWindows.isEmpty)
        XCTAssertTrue(NSApp.windows.filter { $0.identifier?.rawValue == AX.listWindow && $0.isVisible }.isEmpty)
    }

    // MARK: Row size

    /// Checklist: Workspace Settings, General, Display: the list's row size is small, medium or large →
    /// rows, text and icons scale together, nothing is clipped at any size, and the choice is saved with the
    /// show.
    func testRowSizeScalesRowsTextAndIconsTogetherAndIsSavedWithTheShow() async throws {
        let opened = try await openFromSidebar(list)
        let settings = wc.settingsWindow
        await settings.present().value
        settings.show(page: .general)
        XCTAssertEqual(store.cueListRowSize, .medium, "a show that never said is medium")
        func radio(_ size: RowSize) throws -> NSButton { try XCTUnwrap(settings.rowSizeButtons[size]) }
        XCTAssertEqual(try radio(.medium).state, .on)
        var seen: [CGFloat] = []
        for size in [RowSize.large, .small, .medium] {
            try radio(size).performClick(nil)
            await assertEventually { self.store.cueListRowSize == size }
            await assertEventually { self.wc.cueList.rowSize == size && opened.cueList.rowSize == size }
            for vc in [wc.cueList, opened.cueList] {
                vc.view.layoutSubtreeIfNeeded()
                vc.outlineView.tile()
                vc.outlineView.layoutSubtreeIfNeeded()
                XCTAssertEqual(vc.outlineView.rowHeight, size.rowHeight)
                XCTAssertEqual(
                    vc.outlineView.tableColumns.first { $0.identifier.rawValue == "status" }?.width, size.statusWidth)
                let row = vc.outlineView.row(forItem: try XCTUnwrap(vc.node(intro)))
                let nameColumn = vc.outlineView.column(withIdentifier: NSUserInterfaceItemIdentifier("name"))
                let name = try XCTUnwrap(
                    vc.outlineView.view(atColumn: nameColumn, row: row, makeIfNecessary: true) as? CueCell)
                XCTAssertEqual(name.label.font?.pointSize, size.fontSize, "the text scales with the row")
                XCTAssertLessThanOrEqual(name.label.font?.boundingRectForFont.height ?? 0, size.rowHeight + 4)
                let status = try XCTUnwrap(
                    vc.outlineView.view(atColumn: 0, row: row, makeIfNecessary: true) as? CueCell)
                status.layoutSubtreeIfNeeded()
                for image in status.images where !image.isHidden {
                    XCTAssertLessThanOrEqual(image.frame.width, size.iconSide + 0.5, "icons are \(size.iconSide) wide")
                    XCTAssertLessThanOrEqual(
                        image.frame.maxX, status.bounds.maxX + 0.5,
                        "no icon is clipped by its column (\(size), image \(image.frame), cell \(status.frame))")
                    XCTAssertLessThanOrEqual(image.frame.height, status.bounds.height + 0.5, "nor by its row")
                }
                let targetColumn = vc.outlineView.column(withIdentifier: NSUserInterfaceItemIdentifier("target"))
                let target = try XCTUnwrap(
                    vc.outlineView.view(atColumn: targetColumn, row: row, makeIfNecessary: true) as? CueCell)
                target.layoutSubtreeIfNeeded()
                XCTAssertEqual(
                    target.chooseButton.frame.size, NSSize(width: size.iconSide, height: size.iconSide),
                    "the Target icon too")
            }
            seen.append(size.rowHeight)
        }
        XCTAssertEqual(seen, [34, 20, 24])
        // Saved with the show: large again, written to the file, and read back.
        try radio(.large).performClick(nil)
        await assertEventually { self.store.cueListRowSize == .large }
        let url = URL(fileURLWithPath: try XCTUnwrap(store.document?.path))
        saveURL = url
        _ = await app.saveWorkspace(store)
        await assertEventually { self.store.document?.dirty == false }
        let saved = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
        XCTAssertEqual(saved["workspace"]?["settings"]?["cue_list_row_size"]?.stringValue, "large")
        settings.close()
    }

    /// A name typed in a cell of a list window, not left yet: Show Mode, Close and Quit put it in the show
    /// first, as they do one typed in the main window's list.
    func testACellTypedInAListWindowIsKeptByShowModeCloseAndQuit() async throws {
        let opened = try await openFromSidebar(list)
        let doc = try XCTUnwrap(app.windows.keys.first)
        let path = try XCTUnwrap(store.document?.path)
        let store = store
        func type(_ text: String) throws {
            let window = try XCTUnwrap(opened.window)
            opened.cueList.select([intro])
            window.makeFirstResponder(opened.cueList.outlineView)
            XCTAssertTrue(opened.cueList.beginEditFromKey("name"))
            let editor = try XCTUnwrap(opened.cueList.cellEditor.currentEditor() as? NSTextView)
            editor.insertText(text, replacementRange: NSRange(location: 0, length: (editor.string as NSString).length))
        }
        try type("Typed for the show")
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertEqual(store.model?.cue(intro)?.name, "Typed for the show")
        await wc.requestShowMode(false)
        try type("Typed for the close")
        alerts.saveChoices = [.save]
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed)
        let saved = try String(contentsOfFile: path, encoding: .utf8)
        XCTAssertTrue(saved.contains("Typed for the close"))
    }

    /// Another list is chosen in the window's menu while a name is being typed: the name goes to its cue, and
    /// nothing says that the cue is gone.
    func testChoosingAnotherListWhileTypingACellKeepsWhatWasTyped() async throws {
        let other = try await addList("Pre-show")
        let opened = try await openFromSidebar(list)
        let window = try XCTUnwrap(opened.window)
        opened.cueList.select([intro])
        window.makeFirstResponder(opened.cueList.outlineView)
        XCTAssertTrue(opened.cueList.beginEditFromKey("name"))
        let editor = try XCTUnwrap(opened.cueList.cellEditor.currentEditor() as? NSTextView)
        editor.insertText(
            "House open", replacementRange: NSRange(location: 0, length: (editor.string as NSString).length))
        opened.picker.selectItem(withTitle: "Pre-show")
        opened.picker.sendAction(opened.picker.action, to: opened.picker.target)
        XCTAssertEqual(opened.cueList.listID, other)
        await assertEventually("the cue has the name") { self.store.model?.cue(self.intro)?.name == "House open" }
        XCTAssertNotEqual(wc.footer.noticeLabel.stringValue, loc("cuelist.edit.cueGone"))
        opened.cueList.showList(list)
        XCTAssertEqual(try nameText(opened.cueList, intro), "House open")
    }

    // MARK: Closing groups

    private let firstChild: ModelID = "00000000-0000-0000-0000-000000000021"

    /// The group open with its first child selected and standing by, in the workspace window.
    private func childStandsBy() async throws {
        keyWindowOverride = wc.window
        wc.cueList.outlineView.expandItem(wc.cueList.node(group))
        wc.cueList.selectAsUser([firstChild])
        await assertEventually { self.store.engineHeads[self.list] == self.firstChild }
        XCTAssertEqual(wc.inspector.selection, [firstChild])
    }

    /// The inspector shows what is highlighted; the playhead is still on the child, and GO starts that child
    /// alone.
    private func assertOnlyTheViewChanged() async throws {
        XCTAssertEqual(wc.inspector.selection, wc.cueList.selectedIDs(), "the inspector shows the highlighted cue")
        await settle()
        XCTAssertEqual(store.playheads[list], firstChild)
        XCTAssertEqual(store.engineHeads[list], firstChild, "the playhead stays on the child")
        await app.perform(.go).value
        await assertEventually { self.store.cueStates[self.firstChild]?.state.isActive == true }
        XCTAssertNotEqual(
            store.cueStates["00000000-0000-0000-0000-000000000022"]?.state.isActive, true, "not the whole group")
    }

    /// Closing a group is a way of viewing it (QLab: a group acts alike open or closed): the triangle does not
    /// move the playhead off the child inside that stands by.
    func testClosingAGroupByItsTriangleLeavesThePlayheadOnTheChildStandingBy() async throws {
        try await childStandsBy()
        let list = wc.cueList
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let row = list.outlineView.row(forItem: try XCTUnwrap(list.node(group)))
        let rowView = try XCTUnwrap(list.outlineView.rowView(atRow: row, makeIfNecessary: true))
        let triangle = try XCTUnwrap(
            rowView.subviews.first { $0.identifier == NSOutlineView.disclosureButtonIdentifier } as? NSButton)
        triangle.performClick(nil)
        XCTAssertFalse(list.outlineView.isItemExpanded(list.node(group)))
        try await assertOnlyTheViewChanged()
    }

    /// The `<` key too, and the inspector follows the highlight to the group.
    func testClosingEveryGroupByKeyShowsTheHighlightedGroupInTheInspector() async throws {
        try await childStandsBy()
        wc.cueList.setAllGroups(open: false)
        XCTAssertEqual(wc.cueList.selectedIDs(), [group], "the highlight is on the closed group")
        try await assertOnlyTheViewChanged()
    }

    // MARK: Menu commands with a list window key

    /// Chooses the menu-bar item of `action` as the user does: nothing when it is off. Whether it was on.
    @discardableResult
    private func choose(_ action: Selector) throws -> Bool {
        let delegate = AppDelegate()
        delegate.appController = app
        let item = try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items).first { $0.action == action })
        guard delegate.validateMenuItem(item) else { return false }
        delegate.perform(action, with: item)
        return true
    }

    /// Types `number` in the cue prompt and presses its button.
    private func answerCuePrompt(_ number: String) throws {
        let prompt = try XCTUnwrap(wc.cuePrompt, "the prompt is up")
        prompt.field.stringValue = number
        prompt.primary.performClick(nil)
    }

    /// A second list of two numbered Memo cues in a window of its own, that window key.
    private func secondListKey() async throws -> (window: ListWindowController, list: ModelID, cues: [ModelID]) {
        let other = try await addList("Pre-show")
        let opened = try XCTUnwrap(wc.openListWindow(other))
        var cues: [ModelID] = []
        for number in ["71", "72"] {
            let added = await opened.editor.add(.memo)
            let made = try XCTUnwrap(added)
            guard case .success = await store.send(command: .setNumber(made, number)) else {
                XCTFail("number")
                break
            }
            cues.append(made)
        }
        await assertEventually { opened.cueList.roots.map(\.cue.number) == ["71", "72"] }
        opened.cueList.selectAsUser([cues[0]])
        await assertEventually { self.store.engineHeads[other] == cues[0] }
        keyWindowOverride = opened.window
        return (opened, other, cues)
    }

    /// Move Playhead to Cue with a list window key: the prompt is on that window, the number is looked for in
    /// its list and its playhead moves, so the next GO there fires the cue asked for; the main window's list
    /// keeps its own.
    func testMovePlayheadToCueInAListWindowMovesThatListsPlayhead() async throws {
        let (opened, other, cues) = try await secondListKey()
        XCTAssertTrue(try choose(#selector(AppDelegate.movePlayheadToCue(_:))))
        XCTAssertIdentical(opened.window?.attachedSheet, wc.cuePrompt?.window, "the sheet is on the list window")
        try answerCuePrompt("72")
        await assertEventually("its playhead moved") { self.store.engineHeads[other] == cues[1] }
        XCTAssertEqual(store.engineHeads[list], intro)
        await app.perform(.go).value
        try await real.advance(seconds: 0.05)
        await assertEventually("GO fires the cue asked for") { self.store.played.contains(cues[1]) }
        XCTAssertFalse(store.played.contains(cues[0]))
        // A cue of the main window's list is not this list's: nothing moves, and the footer says so.
        XCTAssertTrue(try choose(#selector(AppDelegate.movePlayheadToCue(_:))))
        try answerCuePrompt("2")
        await settle()
        XCTAssertEqual(store.engineHeads[list], intro, "the main list's playhead stays")
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, String(format: loc("cue.prompt.notFound"), "2"))
    }

    /// The list a cue prompt was opened for is the one it answers, whichever window is key by then.
    func testTheCuePromptAnswersForTheListItWasOpenedOn() async throws {
        let (_, other, cues) = try await secondListKey()
        XCTAssertTrue(try choose(#selector(AppDelegate.movePlayheadToCue(_:))))
        keyWindowOverride = wc.window
        try answerCuePrompt("72")
        await assertEventually { self.store.engineHeads[other] == cues[1] }
        XCTAssertEqual(store.engineHeads[list], intro)
    }

    /// Select Cue with a list window key selects in that window, its playhead button that list's playhead cue.
    func testSelectCueInAListWindowSelectsThere() async throws {
        let (opened, other, cues) = try await secondListKey()
        let main = wc.cueList.selectedIDs()
        XCTAssertTrue(try choose(#selector(AppDelegate.selectCue(_:))))
        try answerCuePrompt("72")
        await assertEventually { opened.cueList.selectedIDs() == [cues[1]] }
        await assertEventually { self.store.engineHeads[other] == cues[1] }
        opened.cueList.select([cues[0]])
        XCTAssertTrue(try choose(#selector(AppDelegate.selectCue(_:))))
        let playhead = try XCTUnwrap(wc.cuePrompt?.playhead)
        XCTAssertTrue(playhead.isEnabled)
        playhead.performClick(nil)
        XCTAssertEqual(opened.cueList.selectedIDs(), [cues[1]], "its own playhead's cue")
        XCTAssertEqual(wc.cueList.selectedIDs(), main, "the main window's selection stays")
        XCTAssertEqual(store.engineHeads[list], intro)
    }

    /// Shuffle with a list window key shuffles the group selected there, wherever the main window's selection is.
    func testShuffleInAListWindowShufflesItsGroup() async throws {
        let (opened, _, cues) = try await secondListKey()
        let added = await opened.editor.add(.group, after: cues)
        let made = try XCTUnwrap(added)
        guard
            case .success = await store.send(
                command: .setProperty(made, .groupMode(type: "playlist", loop: false, shuffle: false)))
        else { return XCTFail("mode") }
        opened.cueList.selectAsUser([made])
        await assertEventually { opened.cueList.selectedPlaylist?.id == made }
        func order() -> [ModelID] { store.model?.cue(made)?.children.map(\.id) ?? [] }
        XCTAssertEqual(order(), cues)
        let main = store.model?.cueLists.first { $0.id == list }
        XCTAssertTrue(try choose(#selector(AppDelegate.shuffleGroupOrder(_:))))
        await assertEventually("the group's cues changed places") { order() == cues.reversed() }
        XCTAssertEqual(store.model?.cueLists.first { $0.id == self.list }, main, "the main list is as it was")
    }

    /// Files dropped on a list while the disk is slow to say what they are, and another list chosen meanwhile:
    /// they land in the list they were dropped on, at that place, and the other list's playhead stays.
    func testFilesDroppedOnAListLandThereThoughAnotherIsChosenMeanwhile() async throws {
        let other = try await addList("Pre-show")
        wc.cueList.showList(other)
        let added = await wc.editor.add(.memo)
        let standing = try XCTUnwrap(added)
        await assertEventually { self.store.model?.cue(standing) != nil }
        guard case .success = await store.transport(.setPlayhead(list: other, cue: standing)) else {
            return XCTFail("playhead")
        }
        await assertEventually { self.store.engineHeads[other] == standing }
        wc.cueList.showList(list)
        let file = try dropped()
        let answer = holdDisk()
        wc.cueList.onFileDrop?(.insert([file], nil, 1), 0)
        await assertEventually { answer.asked }
        wc.cueList.showList(other)
        wire.forgetSent()
        answer.release()
        func cues(_ id: ModelID) -> [Cue] { store.model?.cueLists.first { $0.id == id }?.cues ?? [] }
        await assertEventually("in the list dropped on, where it was dropped") {
            cues(self.list).count > 1 && cues(self.list)[1].kindType == "audio"
                && cues(self.list)[1].raw["kind"]?["media"]?.stringValue == file.standardizedFileURL.path
        }
        await settle()
        XCTAssertEqual(cues(other).map(\.id), [standing], "nothing in the list chosen meanwhile")
        XCTAssertEqual(store.engineHeads[other], standing)
        XCTAssertEqual(wc.cueList.selectedIDs(), [standing])
        XCTAssertFalse(
            wire.sent.contains { if case .transport(_, .setPlayhead) = $0 { return true } else { return false } })
    }

    /// The list is deleted before the disk answers: the files go nowhere, and the operator is told.
    func testFilesDroppedOnAListSinceDeletedAreRefusedWithANotice() async throws {
        let other = try await addList("Pre-show")
        wc.cueList.showList(other)
        var notices: [String] = []
        wc.editor.notify = { notices.append($0) }
        let file = try dropped()
        let answer = holdDisk()
        wc.cueList.onFileDrop?(.insert([file], nil, 0), 0)
        await assertEventually { answer.asked }
        guard case .success = await store.send(command: .removeCueList(id: other)) else { return XCTFail("delete") }
        await assertEventually { self.wc.cueList.listID == self.list }
        let before = store.model?.cueLists
        answer.release()
        await assertEventually { notices == [loc("edit.error.dropPlaceGone")] }
        await settle()
        XCTAssertEqual(store.model?.cueLists, before)
    }

    /// A file dropped on a cue whose list is no longer shown still replaces that cue's file.
    func testAFileDroppedOnACueReplacesItsFileThoughAnotherListIsChosenMeanwhile() async throws {
        let other = try await addList("Pre-show")
        wc.cueList.showList(list)
        let made = await wc.editor.addFiles([try dropped()], parent: nil, index: 0)
        let cue = try XCTUnwrap(made.first)
        await assertEventually { self.store.model?.cue(cue) != nil }
        let file = try dropped()
        let answer = holdDisk()
        wc.cueList.onFileDrop?(.replace(cue, file), 0)
        await assertEventually { answer.asked }
        wc.cueList.showList(other)
        answer.release()
        await assertEventually {
            self.store.model?.cue(cue)?.raw["kind"]?["media"]?.stringValue == file.standardizedFileURL.path
        }
    }

    /// The main window's look at dropped files, held until `release`.
    private final class HeldDisk {
        private var answers: [() -> Void] = []
        var asked: Bool { !answers.isEmpty }
        func hold(_ answer: @escaping () -> Void) { answers.append(answer) }
        func release() {
            let all = answers
            answers = []
            for answer in all { answer() }
        }
    }

    private func holdDisk() -> HeldDisk {
        let held = HeldDisk()
        wc.editor.folderFinder.scheduler = ManualScheduler()
        wc.editor.folderFinder.run = { work, deliver in held.hold { deliver(work()) } }
        wc.editor.dropReader.scheduler = ManualScheduler()
        wc.editor.dropReader.run = { work in held.hold(work) }
        return held
    }

    /// A sound file as Finder drops it.
    private func dropped() throws -> URL {
        let source = try XCTUnwrap(
            Bundle(for: ListWindowTests.self).url(forResource: "TestShows", withExtension: nil)?
                .appendingPathComponent("Demo/media/a.wav"))
        let url = real.folder.appendingPathComponent("\(UUID().uuidString).wav")
        try FileManager.default.copyItem(at: source, to: url)
        return url
    }

    /// Renumber with a list window key: the sheet on that window, for the cues selected there.
    func testRenumberInAListWindowRenumbersItsSelection() async throws {
        let (opened, _, cues) = try await secondListKey()
        wc.cueList.select([intro])
        opened.cueList.select(cues)
        XCTAssertTrue(try choose(#selector(AppDelegate.renumberCues(_:))))
        let sheet = try XCTUnwrap(opened.window?.attachedSheet, "the sheet is on the list window")
        XCTAssertNil(wc.window?.attachedSheet)
        func all(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(all) }
        let views = all(try XCTUnwrap(sheet.contentView))
        let start = views.compactMap { $0 as? NSTextField }.first { $0.accessibilityIdentifier() == "renumber-start" }
        try XCTUnwrap(start).stringValue = "80"
        try XCTUnwrap(views.compactMap { $0 as? NSButton }.first { $0.title == loc("edit.renumber.ok") })
            .performClick(nil)
        await assertEventually { opened.cueList.roots.map(\.cue.number) == ["80", "81"] }
        XCTAssertEqual(store.model?.cue(intro)?.number, "1", "the main window's selection is not renumbered")
    }

    /// Paste Levels and Paste Fade Shape with a list window key go onto the cues selected there.
    func testPasteLevelsAndFadeShapeInAListWindowGoOntoItsSelection() async throws {
        let slam: ModelID = "00000000-0000-0000-0000-000000000021"
        let rain: ModelID = "00000000-0000-0000-0000-000000000022"
        wc.cuePasteboard = NSPasteboard.withUniqueName()
        var levels = try XCTUnwrap(store.model?.cue(intro)?.raw["kind"]?["levels"])
        levels.set("master_db", .double(-7))
        var fadeIn = try XCTUnwrap(store.model?.cue(intro)?.raw["kind"]?["fade_in"])
        fadeIn.set("duration", .double(2.5))
        guard
            case .success = await store.send(
                command: .setProperty(intro, .kindFields(["levels": levels, "fade_in": fadeIn])))
        else { return XCTFail("levels") }
        func kind(_ id: ModelID) -> JSONValue? { store.model?.cue(id)?.raw["kind"] }
        await assertEventually { kind(self.intro)?["fade_in"]?["duration"]?.doubleValue == 2.5 }
        let opened = try await openFromSidebar(list)
        let copied = await wc.editor.copySelection(of: [intro])
        XCTAssertTrue(copied)
        wc.cueList.select([slam])
        opened.cueList.select([rain])
        keyWindowOverride = opened.window
        let before = store.model?.cue(slam)?.raw
        XCTAssertTrue(try choose(#selector(AppDelegate.pasteLevels(_:))))
        await assertEventually("the cue selected in the list window took them") {
            kind(rain)?["levels"]?["master_db"]?.doubleValue == -7
        }
        XCTAssertTrue(try choose(#selector(AppDelegate.pasteFadeShape(_:))))
        await assertEventually("and the fade") { kind(rain)?["fade_in"]?["duration"]?.doubleValue == 2.5 }
        XCTAssertEqual(store.model?.cue(slam)?.raw, before, "the main window's cue is left alone")
    }

    /// Revert Fade with a list window key is for the Fade selected there.
    func testRevertFadeInAListWindowIsForItsSelection() async throws {
        let opened = try await openFromSidebar(list)
        wc.cueList.select([intro])
        opened.cueList.select([fade])
        keyWindowOverride = opened.window
        XCTAssertTrue(try choose(#selector(AppDelegate.revertFade(_:))), "on for the Fade selected there")
        await assertEventually {
            self.wire.sent.contains {
                if case .transport(_, .revertFade(let c)) = $0 { return c == self.fade } else { return false }
            }
        }
        opened.cueList.select([intro])
        wc.cueList.select([fade])
        XCTAssertFalse(try choose(#selector(AppDelegate.revertFade(_:))), "off with no Fade selected there")
    }

    /// Jump to Targets with a list window key: the targets are selected in that window; the main window
    /// keeps the list it shows and its selection.
    func testJumpToTargetsInAListWindowSelectsThere() async throws {
        let (_, other, cues) = try await secondListKey()
        let opened = try await openFromSidebar(list)
        wc.cueList.showList(other)
        wc.cueList.select([cues[0]])
        opened.cueList.select([fade])
        keyWindowOverride = opened.window
        XCTAssertTrue(try choose(#selector(AppDelegate.jumpToTargets(_:))))
        XCTAssertEqual(opened.cueList.selectedIDs(), [intro])
        XCTAssertEqual(wc.cueList.listID, other)
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]])
    }

    /// The bars and the inspector belong to the main window: Find, Load to Time and Take Levels from Target
    /// are off while a list window is key, so none acts on a list the operator is not in.
    func testCommandsOfTheMainWindowsBarsAndInspectorAreOffInAListWindow() async throws {
        let opened = try await openFromSidebar(list)
        wc.cueList.selectAsUser([fade])
        await assertEventually { self.wc.inspector.selection == [self.fade] }
        keyWindowOverride = wc.window
        let delegate = AppDelegate()
        delegate.appController = app
        let actions = [
            #selector(AppDelegate.showFind(_:)), #selector(AppDelegate.findNextCue(_:)),
            #selector(AppDelegate.findPreviousCue(_:)), #selector(AppDelegate.loadToTime(_:)),
            #selector(AppDelegate.takeLevelsFromTarget(_:)),
        ]
        func all(_ menu: NSMenu) -> [NSMenuItem] { menu.items.flatMap { [$0] + ($0.submenu.map(all) ?? []) } }
        let items = all(MainMenu.make().bar)
        for action in actions {
            let item = try XCTUnwrap(items.first { $0.action == action })
            keyWindowOverride = wc.window
            XCTAssertTrue(delegate.validateMenuItem(item), "\(action) in the main window")
            keyWindowOverride = opened.window
            XCTAssertFalse(delegate.validateMenuItem(item), "\(action) in a list window")
        }
    }
}

/// CL-04: carts, against the real engine with the app's controller, on the bundled show "Cart" (a list "Main"
/// with three Audio cues, and a 4 by 4 cart holding: 11 at 1,1, 12 looping at 1,2, 13 at 2,3 with a K hotkey that
/// stops it on release, 14 broken (its file is missing) at 2,1, 15 a Memo at 3,4, 16 a Start cue of list cue 1
/// at 4,2). Each test is one acceptance flow of the cart issue, named after it.
@MainActor
final class CartTests: ListWindowHarness {
    let cart: ModelID = "00000000-0000-0000-0000-000000000002"
    let one: ModelID = "00000000-0000-0000-0000-000000000101"
    let c11: ModelID = "00000000-0000-0000-0000-000000000201"
    let c12: ModelID = "00000000-0000-0000-0000-000000000202"
    let c13: ModelID = "00000000-0000-0000-0000-000000000203"
    let c14: ModelID = "00000000-0000-0000-0000-000000000204"
    let c16: ModelID = "00000000-0000-0000-0000-000000000206"
    private var pasteboard: NSPasteboard!

    override var showName: String { name.contains("CreateACart") ? "Demo" : "Cart" }

    /// The cart moved ahead of the cue list in the file, for the test that needs it.
    override func editShow(_ folder: URL) throws {
        guard name.contains("CartFirst") else { return }
        let url = folder.appendingPathComponent("Cart.openlab")
        var show = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
        let lists = show["workspace"]?["cue_lists"]?.arrayValue ?? []
        show["workspace"]?.set("cue_lists", .array(Array(lists.reversed())))
        try show.text().write(to: url, atomically: true, encoding: .utf8)
    }

    private var grid: CartGridView { wc.cueList.cartGrid }

    private func at(_ row: Int, _ column: Int) -> CartPosition { CartPosition(row: row, column: column) }

    private func tile(_ row: Int, _ column: Int) throws -> CartTileView {
        try XCTUnwrap(grid.tile(at: at(row, column)))
    }

    private func place(_ id: ModelID) -> CartPosition? { store.model?.cue(id)?.cartPosition }

    private var cartCues: [Cue] { store.model?.cueLists.first { $0.id == cart }?.cues ?? [] }

    private func cue(on tile: CartPosition) -> Cue? { cartCues.first { $0.cartPosition == tile } }

    private func state(_ id: ModelID) -> WireCueState { store.cueStates[id]?.state ?? .idle }

    /// The cart shown in the main window, which is the key window, with a clipboard of the test's own.
    private func showCart() async throws {
        keyDoc = try XCTUnwrap(app.windows.keys.first)
        pasteboard = NSPasteboard(name: NSPasteboard.Name("dev.openlab.test.\(UUID().uuidString)"))
        pasteboard.clearContents()
        wc.editor.pasteboard = pasteboard
        wc.cueList.pasteboard = pasteboard
        wc.sidebar.pasteboard = pasteboard
        wc.cueList.showList(cart)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        await assertEventually { self.wc.cueList.showsCart && self.grid.tiles.count == 16 }
        await assertEventually { self.grid.tiles.contains { $0.content.id != nil } }
    }

    /// The cart chosen in the sidebar's Lists tab, as a click on its row: the inspector shows the cart.
    private func chooseCartInSidebar() async throws {
        let side = wc.sidebar
        side.listTable.selectRowIndexes(IndexSet(integer: try sidebarRow(list)), byExtendingSelection: false)
        side.listTable.selectRowIndexes(IndexSet(integer: try sidebarRow(cart)), byExtendingSelection: false)
        let view = wc.inspector.cueListView
        await assertEventually { !view.isHidden && view.listID == self.cart }
    }

    private func advance(_ seconds: Double) async throws { try await real.advance(seconds: seconds) }

    /// The sidebar's Lists row of `id`.
    private func sidebarRow(_ id: ModelID) throws -> Int {
        let side = wc.sidebar
        return try XCTUnwrap(
            side.listRows.firstIndex {
                if case .list(let i) = $0 { return side.lists.indices.contains(i) && side.lists[i].id == id }
                return false
            })
    }

    private func keyEvent(_ chars: String, code: UInt16 = 40) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
    }

    /// A stray cell-editing key with a tile selected opens no field under the tiles: Space still starts the
    /// tile, a cue hotkey still fires, and the next press on a tile names no cue with what was typed.
    func testACellKeyInACartOpensNoFieldAndTheKeysStillFire() async throws {
        try await showCart()
        wc.cueList.cartPressed(at(1, 1), [])
        XCTAssertTrue(wc.window?.firstResponder === wc.cueList.outlineView)
        let name = store.model?.cue(c11)?.name
        for key in ["q", "n", "w"] {
            XCTAssertNil(app.handleKeyDown(try keyEvent(key)), "the edit key \(key) is taken")
            XCTAssertNil(wc.cueList.cellEditor.superview, "no field under the tiles after \(key)")
            XCTAssertNil(wc.cueList.editingCell)
            XCTAssertTrue(wc.window?.firstResponder === wc.cueList.outlineView, "the tiles keep the keys")
        }
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ", code: 49)), "Space is GO")
        try await advance(0.2)
        await assertEventually { self.state(self.c11) == .running }
        XCTAssertNil(app.handleKeyDown(try keyEvent("k")), "the hotkey is taken")
        try await advance(0.2)
        await assertEventually { self.state(self.c13) == .running }
        wc.cueList.cartPressed(at(1, 2), [])
        try await advance(0.1)
        XCTAssertEqual(store.model?.cue(c11)?.name, name, "the name is unchanged")
    }

    /// Show Mode over a cart shows no masthead (no standby line, no notes, no button): a cart has no playhead.
    /// Edit Mode keeps it, with Preview; a cue list in Show Mode keeps it.
    func testInShowModeACartShowsNoMasthead() async throws {
        try await showCart()
        XCTAssertFalse(wc.masthead.isHidden)
        wc.setShowMode(true)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(wc.masthead.isHidden, "no masthead over a cart in Show Mode")
        XCTAssertGreaterThan(wc.cueList.cartScroll.frame.height, 0)
        XCTAssertTrue(try tile(1, 1).startButton.accessibilityPerformPress())
        try await advance(0.2)
        await assertEventually { self.state(self.c11) == .running }
        // A cue list in Show Mode has its masthead.
        wc.cueList.showList(list)
        await assertEventually { !self.wc.cueList.showsCart }
        XCTAssertFalse(wc.masthead.isHidden)
        try await showCart()
        XCTAssertTrue(wc.masthead.isHidden)
        wc.setShowMode(false)
        XCTAssertFalse(wc.masthead.isHidden, "Edit Mode has it back")
        XCTAssertEqual(wc.masthead.goButton.attributedTitle.string, loc("masthead.preview"))
        // The footer's toggle still hides it in Edit Mode, and Show Mode does not bring it back.
        wc.setVisible(.masthead, false)
        wc.setShowMode(true)
        wc.cueList.showList(list)
        await assertEventually { !self.wc.cueList.showsCart }
        XCTAssertTrue(wc.masthead.isHidden, "hidden as the operator asked")
        wc.setShowMode(false)
        wc.setVisible(.masthead, true)
        XCTAssertFalse(wc.masthead.isHidden)
    }

    /// A cart holds no Group cue: the cue toolbar's Group button is off while one is shown, and on again with
    /// a cue list.
    func testTheGroupButtonIsOffOverACart() async throws {
        let toolbar = wc.cueToolbar
        let group = try XCTUnwrap(toolbar.segmentedControls.first)
        XCTAssertTrue(group.isEnabled)
        try await showCart()
        await assertEventually { !group.isEnabled }
        XCTAssertTrue(toolbar.segmentedControls.dropFirst().allSatisfy(\.isEnabled), "the other buttons stay on")
        let count = cartCues.count
        toolbar.add(group: 0, segment: 0)
        XCTAssertNil(toolbar.dragItem(group: 0, segment: 0))
        try await advance(0.1)
        XCTAssertEqual(cartCues.count, count, "nothing added")
        wc.cueList.showList(list)
        await assertEventually { group.isEnabled }
        // Show Mode still locks every button, and leaving it puts Group back as the list allows.
        wc.setShowMode(true)
        XCTAssertFalse(group.isEnabled)
        wc.setShowMode(false)
        XCTAssertTrue(group.isEnabled)
    }

    /// The cart chosen in the sidebar shows its settings; a press on an empty tile then shows no cue selected.
    func testAPressOnAnEmptyTileShowsNoCueInTheInspector() async throws {
        try await showCart()
        try await chooseCartInSidebar()
        XCTAssertFalse(wc.inspector.cueListView.isHidden)
        wc.cueList.cartPressed(at(3, 3), [])
        await assertEventually { self.wc.inspector.cueListView.isHidden }
        XCTAssertFalse(wc.inspector.emptyLabel.isHidden, "no cue selected")
        XCTAssertTrue(try tile(3, 3).isChosen)
    }

    /// At the least window a cart shows one whole row of tiles (medium size); the inspector keeps its least
    /// and the window does not grow.
    func testAtTheLeastWindowACartShowsAWholeRowOfTiles() async throws {
        try await showCart()
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: false)
        window.contentView?.layoutSubtreeIfNeeded()
        wc.cueList.cartScroll.tile()
        XCTAssertEqual(window.frame.size, window.minSize, "the window keeps its least size")
        XCTAssertEqual(grid.size, .medium)
        let visible = wc.cueList.cartScroll.contentView.documentVisibleRect
        let first = try tile(1, 1).frame
        XCTAssertTrue(visible.contains(first), "tile 1,1 \(first) whole in \(visible)")
        XCTAssertGreaterThanOrEqual(wc.inspector.view.frame.height, WorkspaceWindowController.minInspectorHeight)
    }

    /// Showing a cart at the least window, then the list again, never changes the window's size: the cart's
    /// whole row of tiles takes its room from the inspector and masthead, not from a taller window.
    func testSwitchingListsAtTheLeastWindowNeverResizesIt() async throws {
        keyDoc = try XCTUnwrap(app.windows.keys.first)
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: false)
        window.contentView?.layoutSubtreeIfNeeded()
        wc.cueList.showList(list)
        window.contentView?.layoutSubtreeIfNeeded()
        let least = window.frame.size
        let listLeast = try XCTUnwrap(wc.cueListMinHeight).constant
        let preferred = try XCTUnwrap(wc.inspectorHeightConstraint).constant
        wc.cueList.showList(cart)
        await assertEventually { self.wc.cueList.showsCart && self.grid.tiles.count == 16 }
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(window.frame.size, least, "the cart does not grow the window")
        // A shown window grows to what its required constraints ask: the cart asks no more than the list.
        XCTAssertEqual(try XCTUnwrap(wc.cueListMinHeight).constant, listLeast, "the cart's row is not a minimum")
        wc.cueList.cartScroll.tile()
        let visible = wc.cueList.cartScroll.contentView.documentVisibleRect
        XCTAssertTrue(visible.contains(try tile(1, 1).frame), "a whole row of tiles")
        wc.cueList.showList(list)
        await assertEventually { !self.wc.cueList.showsCart }
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(window.frame.size, least, "back on the list the window is as it was")
        XCTAssertEqual(try XCTUnwrap(wc.cueListMinHeight).constant, listLeast)
        XCTAssertEqual(
            try XCTUnwrap(wc.inspectorHeightConstraint).constant, preferred, "the inspector's height is back")
    }

    /// The continue key with a tile selected sends nothing: a cue in a cart does not continue, and the
    /// operator gets no refusal.
    func testTheContinueKeyInACartDoesNothing() async throws {
        try await showCart()
        var said: [String] = []
        wc.editor.notify = { said.append($0) }
        wc.cueList.cartPressed(at(1, 1), [])
        let before = store.model?.cue(c11)?.raw["continue_mode"]
        let revision = store.revision
        XCTAssertNil(app.handleKeyDown(try keyEvent("c")), "the key is taken")
        try await advance(0.1)
        XCTAssertEqual(said, [])
        XCTAssertEqual(store.revision, revision, "no edit was made")
        XCTAssertEqual(store.model?.cue(c11)?.raw["continue_mode"], before)
        // The flag key still works on a tile.
        XCTAssertNil(app.handleKeyDown(try keyEvent("f")))
        await assertEventually { self.store.model?.cue(self.c11)?.raw["flagged"] == .bool(true) }
        XCTAssertEqual(said, [])
    }

    /// A cart first in the list order: the workspace opens on the cue list, and GO and Space fire the list's
    /// cue, never a tile.
    func testWithACartFirstTheWorkspaceOpensOnTheCueListAndGoFiresIt() async throws {
        XCTAssertEqual(store.model?.cueLists.first?.id, cart, "the cart comes first")
        keyDoc = try XCTUnwrap(app.windows.keys.first)
        await assertEventually { self.wc.cueList.listID == self.list }
        XCTAssertFalse(wc.cueList.showsCart)
        XCTAssertTrue(wc.cueList.cartScroll.isHidden)
        XCTAssertEqual(wc.masthead.goButton.attributedTitle.string, loc("masthead.go"))
        wc.sidebar.syncSelection()
        XCTAssertEqual(wc.sidebar.listTable.selectedRow, try sidebarRow(list))
        await app.perform(.go).value
        try await advance(0.1)
        await assertEventually { self.state(self.one) == .running }
        let space = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: " ", charactersIgnoringModifiers: " ", isARepeat: false, keyCode: 49))
        XCTAssertNil(app.handleKeyDown(space), "Space is GO")
        try await advance(0.1)
        let second: ModelID = "00000000-0000-0000-0000-000000000102"
        await assertEventually { self.state(second) == .running }
        XCTAssertTrue(cartCues.allSatisfy { state($0.id) != .running }, "no tile fired")
    }

    func testCreateACartFromTheSidebar() async throws {
        keyDoc = try XCTUnwrap(app.windows.keys.first)
        let side = wc.sidebar
        side.view.layoutSubtreeIfNeeded()
        let lists = store.model?.cueLists.count ?? 0
        XCTAssertFalse(side.newCartButton.isHidden)
        XCTAssertTrue(side.newCartButton.isEnabled)
        side.newCartButton.performClick(nil)
        await assertEventually { self.store.model?.cueLists.count == lists + 1 }
        let made = try XCTUnwrap(store.model?.cueLists.last)
        XCTAssertEqual(made.name, loc("sidebar.newCart.name"))
        XCTAssertEqual(made.cart, CartGrid(rows: 4, columns: 4))
        XCTAssertTrue(made.cues.isEmpty)
        await assertEventually("the new cart is shown and selected") {
            self.wc.cueList.listID == made.id && self.wc.cueList.showsCart
                && (try? self.sidebarRow(made.id)) == side.listTable.selectedRow
        }
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertFalse(wc.cueList.cartScroll.isHidden)
        XCTAssertGreaterThan(wc.cueList.cartScroll.frame.height, 0, "the grid fills the list's place")
        XCTAssertEqual(grid.tiles.count, 16)
        XCTAssertTrue(
            grid.tiles.allSatisfy { $0.content.id == nil && $0.accessibilityLabel()?.isEmpty == false })
        XCTAssertTrue(wc.window?.title.contains(made.name) == true, "\(wc.window?.title ?? "")")
        XCTAssertEqual(wc.masthead.goButton.attributedTitle.string, loc("masthead.preview"))
        XCTAssertFalse(wc.masthead.goButton.isHidden)
        XCTAssertEqual(wc.masthead.standbyField.stringValue, loc("masthead.standby.none"))
        XCTAssertEqual(
            wc.footer.countLabel.stringValue,
            FooterBar.countText(cues: store.model?.cueCount ?? 0, lists: lists, carts: 1))
        XCTAssertTrue(wc.footer.countLabel.stringValue.contains("1 cart"), wc.footer.countLabel.stringValue)
        XCTAssertTrue(side.tabs.label(forSegment: 0)?.contains("1 Cart") == true)
        let cell = try XCTUnwrap(
            side.listTable.view(atColumn: 0, row: try sidebarRow(made.id), makeIfNecessary: true) as? CueListNameCell)
        XCTAssertFalse(cell.stateMark.isHidden, "a cart's row carries its own mark")
        XCTAssertEqual(cell.stateMark.accessibilityLabel(), loc("sidebar.cart"))
        // Show Mode: no new cart, and no Preview button over the tiles.
        wc.setShowMode(true)
        XCTAssertFalse(side.newCartButton.isEnabled)
        XCTAssertTrue(wc.masthead.goButton.isHidden)
        wc.setShowMode(false)
        XCTAssertFalse(wc.masthead.goButton.isHidden)
        // A cue list shown again has GO back.
        wc.cueList.showList(list)
        await assertEventually { self.wc.masthead.goButton.attributedTitle.string == loc("masthead.go") }
    }

    func testAddACueToATile() async throws {
        try await showCart()
        // The empty tile's menu: Paste, off with nothing copied, and Help; the tile is chosen.
        let menu = try XCTUnwrap(wc.cueList.cartMenu(at(3, 3)))
        let items = menu.items.filter { !$0.isSeparatorItem }
        XCTAssertEqual(items.map(\.title), [loc("menu.edit.paste"), loc("menu.help.openLabHelp")])
        XCTAssertFalse(items[0].isEnabled)
        XCTAssertTrue(try tile(3, 3).isChosen)
        // A cue from the toolbox goes on the chosen tile.
        let added = await wc.editor.add(.memo)
        let memo = try XCTUnwrap(added)
        await assertEventually { self.place(memo) == self.at(3, 3) }
        await assertEventually { (try? self.tile(3, 3).content.id) == memo }
        let shown = try tile(3, 3).content
        XCTAssertTrue(shown.title.hasPrefix(store.model?.cue(memo)?.number ?? "-"), shown.title)
        XCTAssertNotNil(shown.kindIcon, "the tile names its type")
        XCTAssertFalse(try tile(3, 3).isChosen, "the choice went with the cue")
        XCTAssertNotNil(try tile(1, 1).content.tint, "a coloured cue's tile is in its colour")
        // A cue type dragged from the toolbox onto an empty tile.
        XCTAssertTrue(grid.drop(.kind(.memo), at: at(4, 4)))
        await assertEventually { self.cue(on: self.at(4, 4))?.kindType == "memo" }
        // An audio file dropped on an empty tile is an Audio cue of that file.
        let show = URL(fileURLWithPath: try XCTUnwrap(store.document?.path)).deletingLastPathComponent()
        let media = show.appendingPathComponent("media/a.wav")
        XCTAssertTrue(grid.drop(.files([media]), at: at(1, 3)))
        await assertEventually { self.cue(on: self.at(1, 3))?.kindType == "audio" }
        XCTAssertTrue(
            cue(on: at(1, 3))?.raw["kind"]?["media"]?.stringValue?.hasSuffix("a.wav") == true,
            "\(String(describing: cue(on: at(1, 3))?.raw["kind"]))")
        // On an occupied tile nothing is taken: no change.
        let count = cartCues.count
        XCTAssertFalse(grid.drop(.files([media]), at: at(1, 1)))
        XCTAssertFalse(grid.drop(.kind(.memo), at: at(1, 1)))
        XCTAssertFalse(grid.drop(.files([show.appendingPathComponent("notes.txt")]), at: at(4, 1)), "not media")
        try await advance(0)
        XCTAssertEqual(cartCues.count, count)
        XCTAssertEqual(cue(on: at(1, 1))?.id, c11)
    }

    func testFireATileByClick() async throws {
        try await showCart()
        let walkIn = try tile(1, 1)
        XCTAssertFalse(walkIn.startButton.isHidden)
        // A screen reader hears the tile's cue and state, and the button by its cue.
        let title = walkIn.content.title
        XCTAssertTrue(walkIn.accessibilityLabel()?.hasPrefix("\(title); ") == true, walkIn.accessibilityLabel() ?? "")
        XCTAssertEqual(walkIn.startButton.accessibilityLabel(), String(format: loc("cart.tile.start.cue"), title))
        XCTAssertTrue(walkIn.startButton.accessibilityPerformPress())
        try await advance(0.1)
        await assertEventually { self.state(self.c11) == .running }
        let playing = "\(title), \(loc("spoken.state.running")); "
        XCTAssertTrue(walkIn.accessibilityLabel()?.hasPrefix(playing) == true, walkIn.accessibilityLabel() ?? "")
        for _ in 0..<5 where store.progress[c11] == nil { try await advance(0.1) }
        await assertEventually(
            "the tile shows it playing: \(walkIn.content.stateLabel) \(walkIn.content.progress != nil) \(walkIn.content.stateIcon != nil) \(state(c11))"
        ) {
            walkIn.content.progress != nil && walkIn.content.stateIcon != nil
                && walkIn.content.stateLabel == CueStateStyle.style(for: .running).label
        }
        XCTAssertFalse(walkIn.content.time.isEmpty)
        XCTAssertEqual(state(c13), .idle, "other tiles are unaffected")
        XCTAssertNil(try tile(2, 3).content.progress)
        XCTAssertTrue(store.cueStates.keys.contains(c11), "Active Cues lists it")
        // A second press does what its second trigger says: nothing here.
        XCTAssertTrue(walkIn.startButton.accessibilityPerformPress())
        try await advance(0.1)
        XCTAssertEqual(state(c11), .running)
        // A broken cue's tile is marked, with the reason as its tooltip, and has no start button.
        let broken = try tile(2, 1)
        await assertEventually { broken.content.broken != nil }
        XCTAssertFalse(broken.brokenMark.isHidden)
        XCTAssertTrue(broken.startButton.isHidden)
        XCTAssertFalse((broken.toolTip ?? "").isEmpty)
        XCTAssertEqual(broken.brokenMark.toolTip, broken.content.broken)
    }

    func testFireByKeyPreviewAndSpace() async throws {
        try await showCart()
        let headBefore = store.playheads[cart]
        // Space (GO) starts the selected tile; no playhead moves.
        wc.cueList.cartPressed(at(1, 1), [])
        XCTAssertEqual(wc.cueList.selectedIDs(), [c11])
        await app.perform(.go).value
        try await advance(0.2)
        await assertEventually { self.state(self.c11) == .running }
        XCTAssertEqual(store.playheads[cart], headBefore)
        XCTAssertNil(store.playheads[cart] ?? nil, "a cart has no playhead")
        // The masthead's Preview button does the same for the tile selected.
        wc.cueList.cartPressed(at(1, 2), [])
        wc.masthead.goButton.performClick(nil)
        try await advance(0.2)
        await assertEventually { self.state(self.c12) == .running }
        XCTAssertEqual(state(c13), .idle)
        // V previews the selected tile.
        wc.cueList.cartPressed(at(2, 3), [])
        await app.perform(.previewSelected).value
        try await advance(0.1)
        await assertEventually { self.store.previewing.contains(self.c13) }
        _ = await store.transport(.stopPreview(cue: c13))
        // A cue hotkey fires the cart's cue with a cue list shown.
        wc.cueList.showList(list)
        await assertEventually { !self.wc.cueList.showsCart }
        _ = await store.transport(.hardStop(cue: c13))
        try await advance(0.1)
        XCTAssertNil(app.handleKeyDown(try keyEvent("k")), "the hotkey is taken")
        try await advance(0.2)
        await assertEventually { self.state(self.c13) == .running }
        // Show Mode: no Preview button, and the tiles still fire.
        try await showCart()
        wc.setShowMode(true)
        XCTAssertTrue(wc.masthead.goButton.isHidden)
        XCTAssertTrue(try tile(4, 2).startButton.accessibilityPerformPress())
        try await advance(0.2)
        await assertEventually("the Start cue on the tile started the list's cue") { self.state(self.one) == .running }
    }

    func testSecondTriggerOnRelease() async throws {
        try await showCart()
        // 13 stops when the press that started it is released.
        let applause = try tile(2, 3)
        applause.startButton.onPress?()
        try await advance(0.2)
        await assertEventually { self.state(self.c13) == .running }
        applause.startButton.onRelease?()
        try await advance(0.2)
        await assertEventually { self.state(self.c13) == .idle }
        // 11 has the box off: its release does nothing.
        let walkIn = try tile(1, 1)
        walkIn.startButton.onPress?()
        try await advance(0.2)
        await assertEventually { self.state(self.c11) == .running }
        walkIn.startButton.onRelease?()
        try await advance(0.2)
        XCTAssertEqual(state(c11), .running)
    }

    /// A cue on a tile has the tile's start button to let go of: its release box is on with no key or note, and
    /// ticked, the button let go stops the cue.
    func testATilesCueHasItsReleaseBoxOnWithNoKeyAndTheButtonLetGoStopsIt() async throws {
        try await showCart()
        let inspector = wc.inspector
        wc.cueList.cartPressed(at(1, 1), [])
        await assertEventually { inspector.cueForEdit?.id == self.c11 }
        XCTAssertFalse(inspector.hotkeyClear.isEnabled, "no key")
        XCTAssertFalse(MidiTriggerSpec(json: store.model?.cue(c11)?.raw["triggers"]?["midi"]).enabled)
        XCTAssertTrue(inspector.onReleaseCheck.isEnabled)
        XCTAssertNil(inspector.onReleaseCheck.toolTip)
        inspector.secondTriggerPopup.selectItem(at: 2)
        _ = inspector.secondTriggerPopup.target?.perform(
            inspector.secondTriggerPopup.action, with: inspector.secondTriggerPopup)
        await assertEventually { self.store.model?.cue(self.c11)?.raw["second_trigger"] == .string("stop") }
        inspector.onReleaseCheck.performClick(nil)
        await assertEventually { self.store.model?.cue(self.c11)?.raw["second_trigger_on_release"] == .bool(true) }
        let button = try tile(1, 1).startButton
        button.onPress?()
        try await advance(0.2)
        await assertEventually { self.state(self.c11) == .running }
        button.onRelease?()
        try await advance(0.2)
        await assertEventually { self.state(self.c11) == .idle }
    }

    func testMoveCopyPasteAndDeleteTiles() async throws {
        try await showCart()
        // A tile dragged to an empty tile moves there; one dragged onto a cue is refused (no swap, no loss).
        XCTAssertTrue(grid.drop(.cue(c11), at: at(3, 3)))
        await assertEventually { self.place(self.c11) == self.at(3, 3) }
        await assertEventually {
            (try? self.tile(3, 3).content.id) == self.c11 && (try? self.tile(1, 1).content.id) == nil
        }
        XCTAssertFalse(grid.drop(.cue(c12), at: at(2, 3)))
        XCTAssertFalse(grid.drop(.cue(one), at: at(3, 1)), "a cue of a cue list is not dragged in")
        await wc.editor.undo()
        await assertEventually { self.place(self.c11) == self.at(1, 1) }
        // Copy, then paste onto the empty tile clicked.
        wc.cueList.cartPressed(at(1, 2), [])
        let copied = await wc.editor.copySelection()
        XCTAssertTrue(copied)
        wc.cueList.cartPressed(at(4, 4), [])
        XCTAssertEqual(wc.cueList.selectedIDs(), [])
        await wc.editor.paste()
        await assertEventually { self.cue(on: self.at(4, 4))?.name == "Loop bed" }
        // With no empty tile clicked, the first free one.
        wc.cueList.cartPressed(at(1, 2), [])
        await wc.editor.paste()
        await assertEventually { self.cue(on: self.at(1, 3))?.name == "Loop bed" }
        let pasted = try XCTUnwrap(cue(on: at(1, 3))?.id)
        // Cut takes the cue off its tile; Undo brings it back on the same tile with its number.
        let number = store.model?.cue(pasted)?.number
        wc.cueList.cartPressed(at(1, 3), [])
        await wc.editor.cutSelection()
        await assertEventually { self.cue(on: self.at(1, 3)) == nil }
        await wc.editor.undo()
        await assertEventually { self.cue(on: self.at(1, 3))?.id == pasted }
        XCTAssertEqual(store.model?.cue(pasted)?.number, number)
        // Delete (the key's command) removes the selected tile's cue; Undo puts it back in place.
        wc.cueList.cartPressed(at(2, 3), [])
        await wc.editor.deleteSelection()
        await assertEventually { self.store.model?.cue(self.c13) == nil }
        await assertEventually { (try? self.tile(2, 3).content.id) == nil }
        await wc.editor.undo()
        await assertEventually { self.place(self.c13) == self.at(2, 3) }
        XCTAssertEqual(store.model?.cue(c13)?.number, "13")
    }

    func testCartInspectorGridSize() async throws {
        try await showCart()
        try await chooseCartInSidebar()
        let view = wc.inspector.cueListView
        XCTAssertEqual(view.tabBar.buttons.map(\.tabID), ["basics", "triggers", CueListInspectorView.grid])
        try XCTUnwrap(view.tabBar.buttons.first { $0.tabID == CueListInspectorView.grid }).performClick(nil)
        XCTAssertFalse(view.gridPane.isHidden)
        XCTAssertEqual([view.rowsField.integerValue, view.columnsField.integerValue], [4, 4])
        XCTAssertEqual([view.rowsStepper.minValue, view.rowsStepper.maxValue], [1, 15])
        // The columns stepper: one more column, drawn at once.
        view.columnsStepper.integerValue = 5
        XCTAssertTrue(view.columnsStepper.sendAction(view.columnsStepper.action, to: view.columnsStepper.target))
        await assertEventually {
            self.wc.cueList.shownCart == CartGrid(rows: 4, columns: 5) && self.grid.tiles.count == 20
        }
        func type(rows: String, columns: String) {
            view.rowsField.stringValue = rows
            view.columnsField.stringValue = columns
            view.controlTextDidEndEditing(
                Notification(name: NSControl.textDidEndEditingNotification, object: view.rowsField))
        }
        // The largest grid: it scrolls when it does not fit.
        type(rows: "15", columns: "15")
        await assertEventually {
            self.wc.cueList.shownCart == CartGrid(rows: 15, columns: 15) && self.grid.tiles.count == 225
        }
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(grid.frame.height, wc.cueList.cartScroll.contentView.bounds.height, "it scrolls down")
        // Out of range: refused here with the range; the fields show the cart's size again.
        for bad in ["16", "0", "x"] {
            view.showGridRefusal(nil)
            type(rows: bad, columns: "15")
            XCTAssertEqual(view.gridMessage.stringValue, loc("inspector.cart.range"))
            XCTAssertFalse(view.gridMessage.isHidden)
            XCTAssertEqual(view.rowsField.integerValue, 15)
        }
        // A size that would leave a cue off the grid (15 is on row 3) is refused with the engine's reason,
        // naming the cue by its number and name in a whole sentence, wrapped inside the tab at the least window.
        view.showGridRefusal(nil)
        type(rows: "2", columns: "15")
        await assertEventually { !view.gridMessage.stringValue.isEmpty }
        await assertEventually { view.rowsField.integerValue == 15 }
        XCTAssertEqual(wc.cueList.shownCart, CartGrid(rows: 15, columns: 15))
        let refusal = view.gridMessage.stringValue
        let c15: ModelID = "00000000-0000-0000-0000-000000000205"
        XCTAssertTrue(refusal.contains("cue 15 “Note to self”"), refusal)
        XCTAssertFalse(refusal.contains(c15.raw), "no internal id: \(refusal)")
        XCTAssertTrue(refusal.hasSuffix("."), refusal)
        let window = try XCTUnwrap(wc.window)
        let size = window.contentLayoutRect.size
        window.setContentSize(NSSize(width: 800, height: 500))
        window.contentView?.layoutSubtreeIfNeeded()
        let shown = view.gridPane.convert(view.gridMessage.frame, from: view.gridMessage.superview)
        XCTAssertTrue(view.gridPane.bounds.contains(shown), "\(shown) inside \(view.gridPane.bounds)")
        XCTAssertGreaterThanOrEqual(
            shown.height, view.gridMessage.cell?.cellSize(forBounds: shown.insetBy(dx: 0, dy: -1000)).height ?? 0,
            "every line is shown")
        window.setContentSize(size)
        // The next change taken clears the refusal.
        type(rows: "14", columns: "15")
        await assertEventually { self.wc.cueList.shownCart == CartGrid(rows: 14, columns: 15) }
        await assertEventually { view.gridMessage.stringValue.isEmpty && view.gridMessage.isHidden }
        type(rows: "15", columns: "15")
        await assertEventually { self.wc.cueList.shownCart == CartGrid(rows: 15, columns: 15) }
        // Saved with the show.
        let url = URL(fileURLWithPath: try XCTUnwrap(store.document?.path))
        saveURL = url
        _ = await app.saveWorkspace(store)
        await assertEventually { self.store.document?.dirty == false }
        let saved = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
        let lists = saved["workspace"]?["cue_lists"]?.arrayValue ?? []
        let stored = lists.first { $0["id"]?.stringValue == cart.raw }?["cart"]
        XCTAssertEqual(stored?["rows"], .int(15))
        XCTAssertEqual(stored?["columns"], .int(15))
    }

    func testCartInspectorBasicsAndTriggers() async throws {
        try await showCart()
        try await chooseCartInSidebar()
        let view = wc.inspector.cueListView
        XCTAssertEqual(view.shownTab, "basics")
        XCTAssertEqual(view.nameField.stringValue, "Cue Cart")
        XCTAssertTrue(view.nameField.isEnabled)
        XCTAssertFalse(
            view.tabBar.buttons.map(\.tabID).contains(CueListInspectorView.timecode), "a cart has no timecode")
        try XCTUnwrap(view.tabBar.buttons.first { $0.tabID == "triggers" }).performClick(nil)
        XCTAssertEqual(view.shownTab, "triggers")
        // A tile's cue: its continue mode reads "do not continue" and cannot be changed.
        wc.cueList.cartPressed(at(2, 3), [])
        await assertEventually { self.wc.inspector.cueListView.isHidden }
        let popup = wc.inspector.continuePopup
        XCTAssertFalse(popup.isEnabled)
        XCTAssertFalse(wc.inspector.postWaitField.isEnabled, "nor its post-wait, which leads to nothing")
        XCTAssertEqual(
            popup.indexOfSelectedItem, InspectorViewController.continueModes.firstIndex(of: "do_not_continue"))
        // Several tiles at once: the same.
        wc.cueList.cartPressed(at(1, 1), [.shift])
        await assertEventually { self.wc.cueList.selectedIDs().count == 2 }
        XCTAssertFalse(wc.inspector.continuePopup.isEnabled)
        XCTAssertFalse(wc.inspector.postWaitField.isEnabled)
        // A list's cue still chooses its own.
        wc.cueList.showList(list)
        wc.cueList.select([one])
        await assertEventually { self.wc.inspector.continuePopup.isEnabled }
        XCTAssertTrue(wc.inspector.postWaitField.isEnabled)
    }

    func testRulesForWhatACartHolds() async throws {
        try await showCart()
        var said: [String] = []
        wc.editor.notify = { said.append($0) }
        let count = cartCues.count
        let group = await wc.editor.add(.group)
        XCTAssertNil(group)
        XCTAssertEqual(said, [loc("edit.error.groupInCart")])
        XCTAssertEqual(cartCues.count, count)
        // A cue that auto-continues, pasted in from the list, lands as do not continue.
        var listCue = try XCTUnwrap(store.model?.cue(one))
        listCue.raw.set("continue_mode", .string("auto_continue"))
        XCTAssertTrue(CueEditor.copyCues([listCue], showPath: store.document?.path, to: pasteboard))
        wc.cueList.cartPressed(at(3, 3), [])
        await wc.editor.paste()
        await assertEventually { self.cue(on: self.at(3, 3)) != nil }
        XCTAssertEqual(cue(on: at(3, 3))?.raw["continue_mode"]?.stringValue, "do_not_continue")
        // A Start cue on a tile runs the list's cue.
        XCTAssertTrue(try tile(4, 2).startButton.accessibilityPerformPress())
        try await advance(0.2)
        await assertEventually { self.state(self.one) == .running }
    }

    func testSwitchAndOrganiseCartsAndLists() async throws {
        try await showCart()
        let side = wc.sidebar
        // Each chosen in the sidebar shows in the main area.
        side.listTable.selectRowIndexes(IndexSet(integer: try sidebarRow(list)), byExtendingSelection: false)
        await assertEventually { self.wc.cueList.listID == self.list && !self.wc.cueList.showsCart }
        XCTAssertTrue(wc.cueList.cartScroll.isHidden)
        side.listTable.selectRowIndexes(IndexSet(integer: try sidebarRow(cart)), byExtendingSelection: false)
        await assertEventually { self.wc.cueList.listID == self.cart && self.wc.cueList.showsCart }
        XCTAssertFalse(wc.cueList.cartScroll.isHidden)
        // The cart in a window of its own: its tiles, which fire there.
        let opened = try XCTUnwrap(wc.openListWindow(cart))
        await assertEventually { opened.cueList.showsCart && opened.cueList.cartGrid.tiles.count == 16 }
        XCTAssertNotNil(opened.cueList.cartGrid.tile(at: at(1, 1))?.content.id)
        opened.cueList.cartGrid.tile(at: at(1, 2))?.startButton.onPress?()
        try await advance(0.2)
        await assertEventually { self.state(self.c12) == .running }
        _ = await store.transport(.hardStop(cue: c12))
        // The last cue list cannot go; a cart can, after a question naming it.
        let mainList = try XCTUnwrap(store.model?.cueLists.first { $0.id == list })
        let theCart = try XCTUnwrap(store.model?.cueLists.first { $0.id == cart })
        XCTAssertFalse(side.isEnabled(.delete, list: mainList))
        XCTAssertTrue(side.isEnabled(.delete, list: theCart))
        var asked: [NSAlert] = []
        side.presentAlert = { alert in
            asked.append(alert)
            return .alertFirstButtonReturn
        }
        await side.confirmAndDelete(list: cart)
        XCTAssertEqual(asked.count, 1)
        XCTAssertTrue(asked.first?.messageText.contains("Cue Cart") == true)
        await assertEventually { self.store.model?.cueLists.contains { $0.id == self.cart } == false }
        await assertEventually { !self.wc.cueList.showsCart }
        _ = await store.undo()
        await assertEventually { self.store.model?.cueLists.first { $0.id == self.cart }?.cues.count == 6 }
        XCTAssertEqual(place(c13), at(2, 3), "undo brings the cues back on their tiles")
        XCTAssertEqual(store.model?.cueLists.first { $0.id == cart }?.cart, CartGrid(rows: 4, columns: 4))
    }

    /// A cart's menu renames it and opens it in a window of its own, with no GO and a selection of its own; a
    /// list's Start, Fade and Stop cues are aimed at its cues by number.
    func testACartIsRenamedAndOpenedFromItsMenuAndAListsCuesAreAimedIntoIt() async throws {
        try await showCart()
        // The menu is a row's in the sidebar, and its question a sheet: both need the window on screen.
        wc.setVisible(.sidebar, true)
        wc.window?.makeKeyAndOrderFront(nil)
        let side = wc.sidebar
        func choose(_ which: SidebarViewController.ListMenuItem) throws {
            let menu = NSMenu()
            side.prepareListMenu(menu, row: try sidebarRow(cart))
            let items = menu.items + menu.items.flatMap { $0.submenu?.items ?? [] }
            // A submenu's own item has an action too, and the first tag: performing it throws.
            let item = try XCTUnwrap(items.first { $0.tag == which.rawValue && $0.action != nil && !$0.hasSubmenu })
            XCTAssertTrue(item.isEnabled)
            _ = item.target?.perform(item.action, with: item)
        }
        try choose(.rename)
        await assertEventually("the question") { self.wc.window?.attachedSheet != nil }
        let sheet = try XCTUnwrap(wc.window?.attachedSheet)
        func fields(_ view: NSView) -> [NSTextField] {
            (view as? NSTextField).map { [$0] } ?? view.subviews.flatMap(fields)
        }
        let field = try XCTUnwrap(sheet.contentView.map(fields)?.first { $0.isEditable })
        XCTAssertEqual(field.stringValue, "Cue Cart")
        field.stringValue = "Spots"
        XCTAssertTrue(pressButton(loc("sidebar.list.rename.ok"), in: sheet))
        await assertEventually { self.store.model?.cueLists.first { $0.id == self.cart }?.name == "Spots" }
        await assertEventually { side.lists.contains { $0.name == "Spots" } }

        wc.cueList.cartPressed(at(1, 1), [])
        try choose(.openInWindow)
        await assertEventually { self.wc.listWindows.count == 1 }
        let opened = try XCTUnwrap(wc.listWindows.first)
        await assertEventually { opened.cueList.showsCart && opened.window?.title.contains("Spots") == true }
        func has<V: NSView>(_ kind: V.Type, in view: NSView) -> Bool {
            view is V || view.subviews.contains { has(kind, in: $0) }
        }
        XCTAssertFalse(has(MastheadView.self, in: try XCTUnwrap(opened.window?.contentView)), "no GO in it")
        opened.cueList.cartPressed(at(1, 2), [])
        XCTAssertEqual(opened.cueList.selectedIDs(), [c12])
        XCTAssertEqual(wc.cueList.selectedIDs(), [c11], "each window has its own")
        opened.close()

        // A list's cues aimed at the cart's looping cue, by its number.
        guard
            case .success = await store.send(command: .setNumber(c12, "77"))
        else { return XCTFail("number") }
        wc.cueList.showList(list)
        await assertEventually { !self.wc.cueList.showsCart }
        var made: [ModelID] = []
        for kind in [NewCueKind.start, .fade, .stop] {
            let added = await wc.editor.add(kind)
            let id = try XCTUnwrap(added)
            await assertEventually { self.wc.inspector.cue?.id == id }
            wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
            let target = wc.inspector.targetField
            XCTAssertTrue(wc.window?.makeFirstResponder(target) == true)
            let editor = try XCTUnwrap(target.currentEditor() as? NSTextView)
            editor.selectAll(nil)
            editor.insertText("77", replacementRange: editor.selectedRange())
            editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
            await assertEventually("\(kind) is aimed at it") {
                self.store.model?.cue(id)?.raw["kind"]?["target"]?.stringValue == self.c12.raw
            }
            made.append(id)
        }
        _ = await store.transport(.start(cue: made[0]))
        try await advance(0.2)
        await assertEventually("the Start cue starts it") { self.state(self.c12) == .running }
        _ = await store.transport(.start(cue: made[2]))
        try await advance(0.2)
        await assertEventually("the Stop cue stops it") { self.state(self.c12) == .idle }
    }

    /// A tile takes its cue's second colour once started and keeps it until Reset All; Stop ends the cue on it.
    func testATileShowsItsSecondColourOnceStartedUntilResetAll() async throws {
        try await showCart()
        for change in [CueProperty.color("red"), .secondColor("green")] {
            guard case .success = await store.send(command: .setProperty(c12, change)) else { return XCTFail("colour") }
        }
        let loop = try tile(1, 2)
        let (red, green) = (CueKindStyle.colours["red"]?.tint, CueKindStyle.colours["green"]?.tint)
        await assertEventually { loop.content.tint == red }
        loop.startButton.onPress?()
        try await advance(0.3)
        await assertEventually("started") { self.state(self.c12) == .running && loop.content.tint == green }
        wc.cueList.cartPressed(at(1, 2), [])
        await app.perform(.stopSelected).value
        try await advance(0.3)
        await assertEventually("stopped") { self.state(self.c12) == .idle && loop.content.progress == nil }
        XCTAssertEqual(loop.content.tint, green, "it has been played")
        await app.perform(.resetAll).value
        try await advance(0.1)
        await assertEventually("reset") { loop.content.tint == red }
    }

    func testTileSizeScrollingAndNarrowWindow() async throws {
        try await showCart()
        // A short screen (GitHub's) leaves the cart less than one large tile, which then shrinks to fit:
        // hidden, the inspector gives it the room.
        wc.setVisible(.inspector, false)
        let settings = wc.settingsWindow
        await settings.present().value
        settings.show(page: .general)
        XCTAssertEqual(store.cartTileSize, .medium)
        XCTAssertEqual(settings.cartTileSizeButtons[.medium]?.state, .on)
        for size in [RowSize.small, .large, .medium] {
            try XCTUnwrap(settings.cartTileSizeButtons[size]).performClick(nil)
            await assertEventually { self.store.cartTileSize == size && self.grid.size == size }
            wc.window?.contentView?.layoutSubtreeIfNeeded()
            XCTAssertEqual(try tile(1, 1).frame.height, size.tileHeight)
        }
        XCTAssertEqual(store.cueListRowSize, .medium, "the list's rows keep their own size")
        settings.close()
        // A full 15 by 15 cart in the least window, at the largest size.
        guard case .success = await store.send(command: .setCartGrid(id: cart, grid: CartGrid(rows: 15, columns: 15)))
        else { return XCTFail("grid") }
        guard case .success = await store.send(command: .setCartTileSize(.large)) else { return XCTFail("size") }
        await assertEventually { self.grid.tiles.count == 225 && self.grid.size == .large }
        let window = try XCTUnwrap(wc.window)
        window.setContentSize(NSSize(width: 800, height: 500))
        window.contentView?.layoutSubtreeIfNeeded()
        wc.cueList.cartScroll.tile()
        let clip = wc.cueList.cartScroll.contentView.bounds
        XCTAssertGreaterThan(grid.frame.width, clip.width, "it scrolls sideways")
        XCTAssertGreaterThan(grid.frame.height, clip.height, "and down")
        XCTAssertTrue(wc.cueList.cartScroll.hasHorizontalScroller && wc.cueList.cartScroll.hasVerticalScroller)
        XCTAssertEqual(wc.cueList.cartScroll.frame.size, wc.cueList.outlineView.enclosingScrollView?.bounds.size)
        for t in grid.tiles {
            XCTAssertTrue(grid.bounds.contains(t.frame), "tile \(t.position) inside the grid")
            XCTAssertGreaterThanOrEqual(t.frame.width, RowSize.large.tileMinWidth)
        }
        let first = try tile(1, 1).frame
        let right = try tile(1, 2).frame
        let below = try tile(2, 1).frame
        XCTAssertLessThan(first.maxX, right.minX, "no tile overlaps the next")
        XCTAssertLessThan(first.maxY, below.minY)
        // The start button stays inside its tile at the smallest size.
        guard case .success = await store.send(command: .setCartTileSize(.small)) else { return XCTFail("size") }
        await assertEventually { self.grid.size == .small }
        let small = try tile(1, 1)
        XCTAssertTrue(small.bounds.contains(small.startButton.frame))
    }

    func testPlayingAndLoopingCuesInACart() async throws {
        try await showCart()
        let walkIn = try tile(1, 1)
        let loop = try tile(1, 2)
        walkIn.startButton.onPress?()
        loop.startButton.onPress?()
        try await advance(0.3)
        await assertEventually { self.state(self.c11) == .running && self.state(self.c12) == .running }
        // The one-second file ends; the looping one plays on.
        try await advance(2.5)
        await assertEventually { self.state(self.c11) == .idle }
        XCTAssertEqual(state(c12), .running)
        await assertEventually { walkIn.content.progress == nil && loop.content.progress != nil }
        XCTAssertEqual(walkIn.content.stateLabel, CueStateStyle.style(for: .idle).label)
        // Pause All and Resume All reach the cart's cue.
        await app.perform(.pauseAll).value
        try await advance(0.1)
        await assertEventually { self.state(self.c12) == .paused }
        await assertEventually { loop.content.stateLabel == CueStateStyle.style(for: .paused).label }
        await app.perform(.resumeAll).value
        try await advance(0.1)
        await assertEventually { self.state(self.c12) == .running }
        // Panic stops it.
        await app.perform(.panic).value
        try await advance(3)
        await assertEventually { self.state(self.c12) == .idle }
        await assertEventually { loop.content.progress == nil }
    }

    func testOscAndShowFileRoundTrip() async throws {
        try await showCart()
        XCTAssertTrue(grid.drop(.cue(c11), at: at(3, 3)))
        await assertEventually { self.place(self.c11) == self.at(3, 3) }
        let url = URL(fileURLWithPath: try XCTUnwrap(store.document?.path))
        saveURL = url
        _ = await app.saveWorkspace(store)
        await assertEventually { self.store.document?.dirty == false }
        let closed = await app.closeWorkspace(store)
        XCTAssertTrue(closed)
        await app.openWorkspace(url: url)
        await assertEventually { self.app.windows.count == 1 && self.store.model != nil }
        try await advance(0)  // the engine takes in the media probes
        try await showCart()
        await assertEventually { (try? self.tile(3, 3).content.id) == self.c11 }
        XCTAssertNil(try tile(1, 1).content.id)
        XCTAssertEqual(store.model?.cueLists.first { $0.id == cart }?.cart, CartGrid(rows: 4, columns: 4))
        await assertEventually(
            "a missing file in a tile is marked as in a list: \(String(describing: try? tile(2, 1).content.id)) \(state(c14))"
        ) {
            (try? self.tile(2, 1).content.broken) != nil
        }
    }
}
