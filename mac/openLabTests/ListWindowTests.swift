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
    let sessionScheduler = ManualScheduler()
    let quitScheduler = ManualScheduler()
    var infoURL: URL!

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
        _ = try await real.open("Demo")
        let session = EngineSession(
            transport: WireTap(),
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

    var wc: WorkspaceWindowController { app.windows.values.first! }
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
        await app.perform(.go)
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
        await app.perform(.go)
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
        await app.perform(.go)
        try await real.advance(seconds: 0.05)
        await assertEventually { self.store.played.contains(cue) }
        XCTAssertEqual(store.playheads[list], intro, "the main list did not move")
        XCTAssertFalse(store.played.contains(intro), "and fired nothing")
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
}
