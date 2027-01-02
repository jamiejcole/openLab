// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// Counts what the Active Cues panel asks of its table.
final class SpyTableView: NSTableView {
    var wholeReloads = 0
    var inserts = 0
    var removals = 0
    override func reloadData() {
        wholeReloads += 1
        super.reloadData()
    }
    override func insertRows(at indexes: IndexSet, withAnimation: NSTableView.AnimationOptions = []) {
        inserts += indexes.count
        super.insertRows(at: indexes, withAnimation: withAnimation)
    }
    override func removeRows(at indexes: IndexSet, withAnimation: NSTableView.AnimationOptions = []) {
        removals += indexes.count
        super.removeRows(at: indexes, withAnimation: withAnimation)
    }
}

/// A button cell that runs `onTrack` as a press begins to be tracked.
@MainActor
private final class ReusingCell: NSButtonCell {
    var onTrack: (() -> Void)?
    private(set) var tracked = false
    override func trackMouse(with event: NSEvent, in cellFrame: NSRect, of controlView: NSView, untilMouseUp: Bool)
        -> Bool
    {
        tracked = true
        onTrack?()
        return super.trackMouse(with: event, in: cellFrame, of: controlView, untilMouseUp: untilMouseUp)
    }
}

@MainActor
final class SidebarTests: XCTestCase {
    static let main: ModelID = "00000000-0000-0000-0000-000000000001"
    static let second: ModelID = "00000000-0000-0000-0000-000000000002"
    static let intro: ModelID = TestSnapshots.intro  // running in `make()`
    static let rain: ModelID = TestSnapshots.rain  // paused in `make()`
    static let door: ModelID = TestSnapshots.door  // loaded in `make()`

    private var rig: Rig!
    private var store: WorkspaceStore { rig.store }
    private let spy = SpyTableView()
    private var side: SidebarViewController!

    /// No engine: the demo show plus a second, empty list "Second", with Intro running, Rain
    /// paused, Door slam loaded and Radio broken.
    private func make() async throws -> WorkspaceWindowController {
        var snap = try TestSnapshots.show()
        var lists = snap["workspace"]?["cue_lists"]?.arrayValue ?? []
        lists.append(.object(["id": .string(Self.second.raw), "name": .string("Second"), "cues": .array([])]))
        snap["workspace"]?.set("cue_lists", .array(lists))
        func state(_ cue: ModelID, _ s: String) -> JSONValue {
            .object(["cue": .string(cue.raw), "state": .string(s)])
        }
        snap.set(
            "cue_states",
            .array([
                state(Self.intro, "running"), state(Self.rain, "paused"), state(Self.door, "loaded"),
                state(TestSnapshots.radio, "broken"),
            ]))
        rig = try Rig.offline(snap)
        let wc = WorkspaceWindowController(store: store)
        // The sidebar the tests watch: a second one around a spy table.
        side = SidebarViewController(store: store, activeTable: spy)
        side.view.frame = NSRect(x: 0, y: 0, width: 280, height: 600)
        return wc
    }

    private func receive(_ json: String) throws {
        XCTAssertEqual(store.receive(try ServerMessage.decode(json)), .applied)
    }

    private func runtime(_ changes: String) throws {
        try receive(#"{"type":"runtime","seq":\#(store.runtimeSeq + 1),"changes":[\#(changes)]}"#)
    }

    private func state(_ cue: ModelID, _ state: String) throws {
        try runtime(#"{"type":"cue_state","cue":"\#(cue)","state":"\#(state)"}"#)
    }

    private func model(upserts: String = "", deletes: String = "") throws {
        try receive(
            #"{"type":"model_changed","revision":\#(store.revision + 1),"upserts":[\#(upserts)],"deletes":[\#(deletes)]}"#
        )
    }

    private func pick(_ wc: WorkspaceWindowController, row: Int) {
        wc.sidebar.listTable.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
    }

    // MARK: Transport strip

    /// Every transport button is enabled and does something: the window controller gives it an
    /// action, Reset all included (QLab's top row: reset, pause, resume, panic).
    func testEveryTransportButtonIsEnabledWithAnAction() async throws {
        let wc = try await make()
        wc.sidebar.loadViewIfNeeded()
        XCTAssertEqual(wc.sidebar.transportButtons.count, 4)
        for (id, button) in wc.sidebar.transportButtons {
            XCTAssertTrue(button.isEnabled, "\(id) is disabled")
            XCTAssertNotNil(button.action, "\(id) has no action")
            XCTAssertNotNil(button.target, "\(id) has no target")
        }
        let reset = try XCTUnwrap(wc.sidebar.transportButtons[AX.transportReset])
        XCTAssertEqual(reset.toolTip, loc("transport.reset"))
    }

    // MARK: Cue lists

    /// Flow: sidebar shown → two tabs only (cue lists and active cues); no Warnings tab. The footer's
    /// warnings button leads to the Status window's Warnings page instead.
    func testTheSidebarHasTwoTabsAndTheFootersWarningsButtonOpensStatus() async throws {
        let wc = try await make()
        wc.sidebar.loadViewIfNeeded()
        XCTAssertEqual(wc.sidebar.tabs.segmentCount, 2)
        let labels = (0..<2).map { wc.sidebar.tabs.label(forSegment: $0) ?? "" }
        XCTAssertTrue(labels[0].contains("Cue List"), labels[0])
        XCTAssertTrue(labels[1].contains("Active Cue"), labels[1])
        for tab in 0..<2 {
            wc.sidebar.showTab(tab)
            XCTAssertFalse((labels[tab]).localizedCaseInsensitiveContains("warning"))
        }
        wc.footer.showWarnings(count: 2)
        wc.footer.warningsButton.performClick(nil)
        XCTAssertEqual(wc.existingStatusWindow?.page, .warnings)
        XCTAssertEqual(wc.sidebar.tabs.selectedSegment, 1, "the sidebar did not change tab")
        wc.existingStatusWindow?.close()
    }

    /// Each transport icon is drawn inside its button's shape with a margin, at the default and the
    /// minimum sidebar width: the glyph at the size the button sets, against the cell's content
    /// area.
    func testTransportIconsFitInsideTheirButtons() async throws {
        let wc = try await make()
        wc.sidebar.loadViewIfNeeded()
        for width in [280, SidebarViewController.minWidth] {
            wc.sidebar.view.frame = NSRect(x: 0, y: 0, width: width, height: 600)
            wc.sidebar.view.layoutSubtreeIfNeeded()
            // The column is laid out at this width (nothing in it holds the sidebar wider).
            XCTAssertEqual(wc.sidebar.tabs.frame.width, width - 20, accuracy: 0.5, "tabs at \(width)")
            for (id, button) in wc.sidebar.transportButtons {
                let cell = try XCTUnwrap(button.cell as? NSButtonCell)
                let content = cell.drawingRect(forBounds: button.bounds)
                let image = try XCTUnwrap(button.image)
                XCTAssertEqual(image.size.width, SidebarViewController.transportIconSize, "\(id)")
                XCTAssertLessThanOrEqual(image.size.height + 4, content.height, "\(id) height at \(width)")
                XCTAssertLessThanOrEqual(image.size.width + 4, content.width, "\(id) width at \(width)")
            }
        }
    }

    func testListsShowEveryListAndTheShownOneIsSelected() async throws {
        let wc = try await make()
        XCTAssertEqual(wc.sidebar.lists.map(\.name), ["Main", "Second"])
        XCTAssertEqual(wc.sidebar.listTable.selectedRow, 0)
        XCTAssertEqual(wc.cueList.listID, Self.main)
    }

    func testSelectingAListSwitchesTheOutlineAndTheListGoAddresses() async throws {
        let wc = try await make()
        XCTAssertGreaterThan(wc.cueList.nodeCount, 0)
        pick(wc, row: 1)
        XCTAssertEqual(wc.cueList.listID, Self.second)
        XCTAssertEqual(wc.cueList.nodeCount, 0)
        pick(wc, row: 0)
        XCTAssertEqual(wc.cueList.listID, Self.main)
        XCTAssertGreaterThan(wc.cueList.nodeCount, 0)
    }

    func testEachWindowHasItsOwnSelectedList() async throws {
        let a = try await make()
        let b = WorkspaceWindowController(store: store)
        pick(a, row: 1)
        XCTAssertEqual(a.cueList.listID, Self.second)
        XCTAssertEqual(b.cueList.listID, Self.main)
        XCTAssertEqual(b.sidebar.listTable.selectedRow, 0)
    }

    func testListUpsertRenamesWithoutSwitchingAndAddsNewLists() async throws {
        let wc = try await make()
        pick(wc, row: 1)
        try model(upserts: #"{"type":"cue_list","id":"\#(Self.second)","name":"Renamed","index":1}"#)
        XCTAssertEqual(wc.sidebar.lists.map(\.name), ["Main", "Renamed"])
        XCTAssertEqual(wc.cueList.listID, Self.second)
        XCTAssertEqual(wc.sidebar.listTable.selectedRow, 1)
        // A new list in front moves the row, not the view.
        try model(upserts: #"{"type":"cue_list","id":"new","name":"Front","index":0}"#)
        XCTAssertEqual(wc.sidebar.lists.map(\.name), ["Front", "Main", "Renamed"])
        XCTAssertEqual(wc.cueList.listID, Self.second)
        XCTAssertEqual(wc.sidebar.listTable.selectedRow, 2)
    }

    func testRemovingTheShownListFallsBackToTheFirst() async throws {
        let wc = try await make()
        pick(wc, row: 1)
        try model(deletes: #"{"type":"cue_list","id":"\#(Self.second)"}"#)
        XCTAssertEqual(wc.sidebar.lists.map(\.name), ["Main"])
        XCTAssertEqual(wc.cueList.listID, Self.main)
        XCTAssertGreaterThan(wc.cueList.nodeCount, 0)
        XCTAssertEqual(wc.sidebar.listTable.selectedRow, 0)
        XCTAssertEqual(wc.sidebar.shownList, Self.main)
    }

    func testRemovingAnotherListKeepsTheShownOne() async throws {
        let wc = try await make()
        try model(deletes: #"{"type":"cue_list","id":"\#(Self.second)"}"#)
        XCTAssertEqual(wc.cueList.listID, Self.main)
        XCTAssertGreaterThan(wc.cueList.nodeCount, 0)
    }

    func testRemovingEveryListEmptiesTheOutline() async throws {
        let wc = try await make()
        try model(deletes: #"{"type":"cue_list","id":"\#(Self.main)"},{"type":"cue_list","id":"\#(Self.second)"}"#)
        XCTAssertNil(wc.cueList.listID)
        XCTAssertEqual(wc.cueList.nodeCount, 0)
        XCTAssertTrue(wc.sidebar.lists.isEmpty)
    }

    func testShowListIgnoresAnUnknownList() async throws {
        let wc = try await make()
        wc.cueList.showList("nope")
        XCTAssertEqual(wc.cueList.listID, Self.main)
    }

    // MARK: Active cues

    func testActiveCuesListRunningAndPausedCuesOnly() async throws {
        _ = try await make()
        XCTAssertEqual(side.activeCues, [Self.intro, Self.rain])  // loaded and broken cues are not active
    }

    /// CL-01: the states that count as active are pinned, so a new state must pick a side.
    func testWhichCueStatesCountAsActive() {
        let active: Set<WireCueState> = [.running, .paused, .fading, .preWaiting, .postWaiting, .stopping]
        XCTAssertEqual(Set(WireCueState.allCases.filter(\.isActive)), active)
        XCTAssertFalse(WireCueState.idle.isActive || WireCueState.loaded.isActive || WireCueState.broken.isActive)
    }

    /// The names the Cue Lists table draws, one per row (not what the controller holds).
    private func drawnListNames(_ side: SidebarViewController) -> [String] {
        side.view.layoutSubtreeIfNeeded()
        return (0..<side.listTable.numberOfRows).map { row in
            let cell = side.listTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? NSTableCellView
            return cell?.textField?.stringValue ?? "(no cell)"
        }
    }

    /// The Cue Lists tab draws a row with each list's name: the one list of a show, then a second added
    /// with New List as its own named row.
    func testEachCueListIsDrawnAsARowWithItsName() async throws {
        let wired = try await Rig.open()
        side = SidebarViewController(store: wired.store, activeTable: spy)
        side.view.frame = NSRect(x: 0, y: 0, width: 280, height: 600)
        XCTAssertEqual(drawnListNames(side), ["Main"])
        side.newListButton.performClick(nil)
        await assertEventually { self.drawnListNames(self.side) == ["Main", "Cue List 2"] }
        let cell = try XCTUnwrap(side.listTable.view(atColumn: 0, row: 1, makeIfNecessary: true) as? NSTableCellView)
        let name = try XCTUnwrap(cell.textField)
        cell.layoutSubtreeIfNeeded()
        XCTAssertTrue(cell.bounds.contains(name.frame), "the name at \(name.frame) is inside its row")
        XCTAssertGreaterThan(name.frame.width, 40)
    }

    /// New List belongs to the Cue Lists tab: the Active Cues tab does not draw it, and it is back on return.
    func testNewListIsDrawnOnTheCueListsTabOnly() async throws {
        let wired = try await Rig.open()
        side = SidebarViewController(store: wired.store, activeTable: spy)
        side.view.frame = NSRect(x: 0, y: 0, width: 280, height: 600)
        XCTAssertFalse(side.newListButton.isHiddenOrHasHiddenAncestor)
        side.showTab(1)
        XCTAssertTrue(side.newListButton.isHiddenOrHasHiddenAncestor, "not on Active Cues")
        side.showTab(0)
        XCTAssertFalse(side.newListButton.isHiddenOrHasHiddenAncestor, "back on Cue Lists")
    }

    /// CL-01: New List asks the engine for an empty list after the last one and shows it once the
    /// engine has accepted.
    func testNewListAddsAnEmptyListAtTheEndAndShowsIt() async throws {
        let wired = try await Rig.open()
        side = SidebarViewController(store: wired.store, activeTable: spy)
        side.view.frame = NSRect(x: 0, y: 0, width: 280, height: 600)
        XCTAssertTrue(side.newListButton.isEnabled)
        var picked: ModelID?
        side.onSelectList = { picked = $0 }
        side.newListButton.performClick(nil)
        await assertEventually { picked != nil }
        // The engine added it after the demo's one list, named in order, empty; the sidebar lists it.
        let lists = try XCTUnwrap(wired.store.model?.cueLists)
        XCTAssertEqual(lists.map(\.name), ["Main", "Cue List 2"])
        XCTAssertEqual(lists.last?.id, picked)
        XCTAssertEqual(lists.last?.cues.count, 0)
        XCTAssertEqual(side.lists.map(\.name), ["Main", "Cue List 2"])
        let sent = wired.wire.commands.filter { $0.json["type"]?.stringValue == "add_cue_list" }
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent.first?.json["index"], .int(1))
    }

    /// Another list chosen while the engine still has a New List or New Cart: the window stays on the list
    /// chosen since, whose cue the next GO is for.
    func testAListAddedAfterAnotherListWasChosenIsNotShown() async throws {
        let wired = try await Rig.open()
        let wc = WorkspaceWindowController(store: wired.store)
        let side = try XCTUnwrap(wc.sidebar)
        let main = try XCTUnwrap(wc.cueList.listID)
        let second: ModelID = "00000000-0000-0000-0000-0000000000c1"
        guard case .success = await wired.store.send(command: .addCueList(id: second, name: "Second", index: 1))
        else { return XCTFail("the second list") }
        for (n, add) in [side.addList, side.addCart].enumerated() {
            wc.cueList.showList(main)
            wired.wire.holdResults = true
            add()
            await assertEventually("added, not answered") { wired.store.model?.cueLists.count == 3 + n }
            wc.cueList.showList(second)
            wired.wire.holdResults = false
            wired.wire.releaseResults()
            await wired.sync()
            for _ in 0..<50 { await Task.yield() }
            XCTAssertEqual(wc.cueList.listID, second)
        }
    }

    /// Show Mode locks every way to add, rename or delete a list: New List (button and its action),
    /// rename and delete refuse, a press adds nothing and the window stays on its list.
    /// Choosing another existing list still works there; back in Edit Mode New List adds again.
    func testInShowModeNoListCanBeAddedRenamedOrDeletedButListsCanStillBeChosen() async throws {
        let wired = try await Rig.open()
        let wc = WorkspaceWindowController(store: wired.store)
        let side = try XCTUnwrap(wc.sidebar)
        side.newListButton.performClick(nil)
        await assertEventually("a second list in Edit Mode") { wired.store.model?.cueLists.count == 2 }
        let lists = try XCTUnwrap(wired.store.model?.cueLists.map(\.id))
        await assertEventually { wc.cueList.listID == lists[1] }
        wc.setShowMode(true)
        await assertEventually { side.listEditLocked }
        XCTAssertFalse(side.newListButton.isEnabled)
        side.newListButton.performClick(nil)
        side.addList()
        try await wired.advance(0.2)
        XCTAssertEqual(wired.store.model?.cueLists.map(\.id), lists, "nothing added")
        XCTAssertEqual(wc.cueList.listID, lists[1], "the window stays on its list")
        XCTAssertEqual(wired.wire.commands.filter { $0.json["type"]?.stringValue == "add_cue_list" }.count, 1)
        // Rename and delete refuse too.
        await side.rename(list: lists[0], to: "Other")
        await side.delete(list: lists[1])
        try await wired.advance(0.2)
        XCTAssertEqual(wired.store.model?.cueLists.map(\.id), lists)
        XCTAssertEqual(wired.store.model?.cueLists.first?.name, "Main")
        // Choosing an existing list is still allowed.
        side.listTable.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        XCTAssertEqual(wc.cueList.listID, lists[0])
        // Back in Edit Mode New List adds again.
        wc.setShowMode(false)
        await assertEventually { !side.listEditLocked }
        XCTAssertTrue(side.newListButton.isEnabled)
        side.newListButton.performClick(nil)
        await assertEventually("a third list") { wired.store.model?.cueLists.count == 3 }
    }

    /// The right-click menu on a list row renames and deletes it; Show Mode refuses both.
    func testListRowMenuRenamesAndDeletesAndRefusesInShowMode() async throws {
        let wired = try await Rig.open()
        let wc = WorkspaceWindowController(store: wired.store)
        side = SidebarViewController(store: wired.store, activeTable: spy)
        let list = try XCTUnwrap(side.lists.first).id
        let sent = { (type: String) -> Int in
            wired.wire.commands.filter { $0.json["type"]?.stringValue == type }.count
        }
        await side.rename(list: list, to: "Front of House")
        XCTAssertEqual(wired.store.model?.cueLists.first?.name, "Front of House", "the engine renamed it")
        await assertEventually { self.side.lists.first?.name == "Front of House" }
        // The only list is never sent for removal (the engine would refuse, naming its id).
        await side.delete(list: list)
        XCTAssertEqual(sent("remove_cue_list"), 0)
        XCTAssertEqual(wired.store.model?.cueLists.map(\.id), [list])
        wc.setShowMode(true)
        await assertEventually { wc.sidebar.listEditLocked }
        side.listEditLocked = true
        await side.rename(list: list, to: "Other")
        await side.delete(list: list)
        XCTAssertEqual(sent("rename_cue_list"), 1, "nothing is sent in Show Mode")
        XCTAssertEqual(sent("remove_cue_list"), 0)
        XCTAssertEqual(wired.store.model?.cueLists.first?.name, "Front of House")
    }

    /// An Active Cues tab with nothing playing says so; the note goes when a cue plays and on any other tab.
    func testActiveCuesTabSaysNothingIsPlayingWhenItIsEmpty() async throws {
        _ = try await make()
        side.showTab(1)
        XCTAssertTrue(side.activeEmptyNote.isHidden, "two cues are active: no note")
        try state(Self.intro, "idle")
        try state(Self.rain, "idle")
        XCTAssertEqual(side.activeCues, [])
        XCTAssertFalse(side.activeEmptyNote.isHidden)
        XCTAssertEqual(side.activeEmptyNote.stringValue, loc("sidebar.active.empty"))
        side.showTab(0)
        XCTAssertTrue(side.activeEmptyNote.isHidden, "not over the other tabs")
        side.showTab(1)
        try state(Self.door, "running")
        XCTAssertTrue(side.activeEmptyNote.isHidden)
    }

    func testCuesAppearAndDisappearWithRuntimeChangesWithoutAFullReload() async throws {
        _ = try await make()
        _ = side.activeTable.numberOfRows
        let reloads = spy.wholeReloads
        try state(Self.door, "running")
        XCTAssertEqual(side.activeCues, [Self.intro, Self.rain, Self.door])  // in the order they started
        XCTAssertEqual(spy.inserts, 1)
        try state(Self.intro, "idle")
        XCTAssertEqual(side.activeCues, [Self.rain, Self.door])
        XCTAssertEqual(spy.removals, 1)
        try state(Self.rain, "post_waiting")  // still active: redrawn, not removed
        XCTAssertEqual(side.activeCues, [Self.rain, Self.door])
        XCTAssertEqual(spy.wholeReloads, reloads)
        try state(Self.door, "broken")
        XCTAssertEqual(side.activeCues, [Self.rain])
    }

    /// Flow "Active Cues order follows the Display setting": with the newest at the bottom the rows are in
    /// the order the cues started; switching the setting turns them over at once, and a cue started later
    /// joins at the top; switched back it turns over again.
    func testActiveCuesFollowTheNewestAtTheTopSetting() async throws {
        _ = try await make()
        _ = side.activeTable.numberOfRows
        XCTAssertEqual(side.activeCues, [Self.intro, Self.rain])
        try model(
            upserts: #"{"type":"settings","name":"general","settings":{"active_cues_newest_top":true}}"#)
        XCTAssertEqual(side.activeCues, [Self.rain, Self.intro], "turned over at once")
        try state(Self.door, "running")
        XCTAssertEqual(side.activeCues, [Self.door, Self.rain, Self.intro], "a later cue joins at the top")
        XCTAssertEqual(side.activeTable.numberOfRows, 3)
        try model(
            upserts: #"{"type":"settings","name":"general","settings":{"active_cues_newest_top":false}}"#)
        XCTAssertEqual(side.activeCues, [Self.intro, Self.rain, Self.door], "and back")
    }

    func testProgressUpdatesTouchOnlyTheirRows() async throws {
        _ = try await make()
        side.clearUpdateLog()
        try receive(#"{"type":"progress","items":[{"cue":"\#(Self.rain)","elapsed":2.5,"remaining":7.5}]}"#)
        XCTAssertEqual(side.updatedActiveRows, [Self.rain])
        XCTAssertEqual(spy.inserts + spy.removals, 0)
        let cell = ActiveCueCell()
        side.fill(cell, Self.rain)
        XCTAssertEqual(cell.times.stringValue, "Paused  00:02.50  -00:07.50")  // rain is paused: frozen times
        XCTAssertEqual(cell.bar.doubleValue, 0.25, accuracy: 0.001)
        // Progress for a cue that is not in the panel touches only the row that lost its progress.
        side.clearUpdateLog()
        try receive(#"{"type":"progress","items":[{"cue":"\#(Self.door)","elapsed":1,"remaining":1}]}"#)
        XCTAssertEqual(side.updatedActiveRows, [Self.rain])
    }

    /// A long name with only a time under it (a loop with no end, a held cue) uses the row's width up to
    /// the buttons; the panic button is at the row's trailing edge, not beside the text.
    func testALongNameWithASingleTimeUsesTheRowsWidth() throws {
        let cell = ActiveCueCell()
        cell.frame = NSRect(x: 0, y: 0, width: 280, height: 56)
        cell.title.stringValue = "1  Thunder rumble in the distance, rolling in from stage left and building"
        cell.times.stringValue = CueTime.running(3.96)
        cell.layoutSubtreeIfNeeded()
        func inCell(_ v: NSView) -> NSRect { v.convert(v.bounds, to: cell) }
        let title = inCell(cell.title)
        let pause = inCell(cell.pauseButton)
        let panic = inCell(cell.panicButton)
        let timesWidth = (cell.times.stringValue as NSString).size(withAttributes: [.font: cell.times.font!]).width
        XCTAssertGreaterThan(title.width, timesWidth + 60, "the name is not cut to the width of the time text")
        XCTAssertGreaterThan(title.width, cell.bounds.width - pause.width - panic.width - 40, "it takes the room")
        XCTAssertGreaterThan(panic.maxX, cell.bounds.width - 14, "the panic button is at the row's edge")
        XCTAssertGreaterThanOrEqual(title.minX + 4, pause.maxX, "the name follows the pause button")
        XCTAssertLessThanOrEqual(title.maxX, panic.minX, "and ends before the panic button")
    }

    /// Flow: an active cue with a long name and its times under it (Intro loops until devamped: the time into its
    /// pass and the time left in it) → in the window's own Active Cues the name uses the row's width up to the
    /// buttons and is not cut to the width of the time text.
    func testAnActiveCueWithALongNameAndItsTimesUsesTheRowsWidthInActiveCues() async throws {
        let long = "Thunder rumble in the distance, rolling in from stage left"
        let wired = try await Rig.open(
            "Demo",
            edit: { folder in
                try editShow(folder.appendingPathComponent("Demo.openlab")) { ws in
                    guard var list = ws["cue_lists"]?.arrayValue?.first, var cues = list["cues"]?.arrayValue,
                        var intro = cues.first
                    else { return }
                    intro.set("name", .string(long))
                    cues[0] = intro
                    list.set("cues", .array(cues))
                    var lists = ws["cue_lists"]?.arrayValue ?? []
                    lists[0] = list
                    ws.set("cue_lists", .array(lists))
                }
            })
        let wc = WorkspaceWindowController(store: wired.store)
        defer { wc.window?.close() }
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(x: 0, y: 0, width: 1100, height: 700), display: true)
        wc.setVisible(.sidebar, true)
        wc.sidebar.tabs.selectedSegment = 1
        wc.sidebar.tabs.performClick(nil)
        guard case .success = await wired.store.transport(.start(cue: Self.intro)) else {
            return XCTFail("start Intro")
        }
        try await wired.advance(0.5)
        await assertEventually { wc.sidebar.activeCues == [Self.intro] && wired.store.progress[Self.intro] != nil }
        window.layoutIfNeeded()
        let cell = try XCTUnwrap(
            wc.sidebar.activeTable.view(atColumn: 0, row: 0, makeIfNecessary: true) as? ActiveCueCell)
        cell.layoutSubtreeIfNeeded()
        XCTAssertTrue(cell.title.stringValue.hasSuffix(long), "the row names Intro: \(cell.title.stringValue)")
        XCTAssertTrue(cell.times.stringValue.contains("-"), "the pass's time left too: \(cell.times.stringValue)")
        func inCell(_ v: NSView) -> NSRect { v.convert(v.bounds, to: cell) }
        let (title, pause, panic) = (inCell(cell.title), inCell(cell.pauseButton), inCell(cell.panicButton))
        let timesWidth = (cell.times.stringValue as NSString).size(withAttributes: [.font: cell.times.font!]).width
        XCTAssertGreaterThan(cell.bounds.width, 200, "the sidebar has its room")
        // The times carry the time left too, so they can be most of a narrow row: the name is wider than
        // them (not cut to their width) and, below, takes the room the buttons leave.
        XCTAssertGreaterThan(title.width, timesWidth, "the name is not cut to the width of the time text")
        XCTAssertGreaterThan(title.width, cell.bounds.width - pause.width - panic.width - 40, "it takes the room")
        XCTAssertGreaterThan(panic.maxX, cell.bounds.width - 14, "the panic button is at the row's edge")
        XCTAssertLessThanOrEqual(title.maxX, panic.minX, "the name ends before the panic button")
    }

    func testPausedAndStoppingCuesKeepTheirProgressAcrossStateChanges() async throws {
        _ = try await make()
        try state(Self.door, "running")
        try receive(#"{"type":"progress","items":[{"cue":"\#(Self.door)","elapsed":1,"remaining":3}]}"#)
        var progressChanges = 0
        let sub = store.changes.sink { if case .progress = $0 { progressChanges += 1 } }
        defer { sub.cancel() }
        try state(Self.door, "paused")
        XCTAssertEqual(store.progress[Self.door]?.elapsed, 1, "paused keeps the frozen progress")
        try state(Self.door, "stopping")
        XCTAssertEqual(store.progress[Self.door]?.elapsed, 1)
        XCTAssertEqual(progressChanges, 0, "no drop and re-add on each state change")
        let cell = ActiveCueCell()
        side.fill(cell, Self.door)
        XCTAssertEqual(cell.times.stringValue, "Stopping  00:01.00  -00:03.00")
        try state(Self.door, "idle")
        XCTAssertNil(store.progress[Self.door])
    }

    func testCueWithoutProgressShowsItsState() async throws {
        _ = try await make()
        let cell = ActiveCueCell()
        side.fill(cell, Self.rain)  // paused, and no progress arrived for it
        XCTAssertEqual(cell.times.stringValue, "Paused")
        XCTAssertEqual(cell.pauseButton.accessibilityLabel(), "Resume")
        side.fill(cell, Self.intro)
        XCTAssertEqual(cell.pauseButton.accessibilityLabel(), "Pause")
    }

    func testDeletingAnActiveCueRemovesItsRow() async throws {
        _ = try await make()
        try model(deletes: #"{"type":"cue","id":"\#(Self.rain)"}"#)
        XCTAssertEqual(side.activeCues, [Self.intro])
    }

    func testSnapshotRebuildsThePanel() async throws {
        _ = try await make()
        try state(Self.door, "running")
        XCTAssertEqual(side.activeCues.count, 3)
        let snap = try Fixtures.json("server", "welcome")["snapshot"] ?? .null
        let json = try JSONValue.object(["type": .string("snapshot"), "snapshot": snap]).text()
        XCTAssertEqual(store.receive(try ServerMessage.decode(json)), .applied)
        XCTAssertEqual(side.activeCues, [Self.intro])
    }

    func testPerCueControlsReportTheRightActions() async throws {
        _ = try await make()
        var actions: [TransportAction] = []
        side.onCueAction = { actions.append($0) }
        func cell(_ row: Int) throws -> ActiveCueCell {
            try XCTUnwrap(side.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell)
        }
        try cell(0).pauseButton.performClick(nil)  // intro runs: pause
        try cell(1).pauseButton.performClick(nil)  // rain is paused: resume
        try cell(1).panicButton.performClick(nil)
        XCTAssertEqual(actions, [.pause(cue: Self.intro), .resume(cue: Self.rain), .panicCue(cue: Self.rain)])
    }

    /// A press on a row's pause button belongs to the cue it began on: when that row's cell is
    /// reused for another cue while the button is held, letting go acts on the first cue.
    func testAPressedPauseButtonActsOnTheCueItWasPressedOnWhenItsCellIsReused() async throws {
        let wc = try await make()
        let window = try XCTUnwrap(wc.window)
        defer { window.close() }
        window.setFrame(NSRect(x: 0, y: 0, width: 1100, height: 700), display: true)
        wc.setVisible(.sidebar, true)
        wc.sidebar.tabs.selectedSegment = 1
        wc.sidebar.tabs.performClick(nil)
        window.makeKeyAndOrderFront(nil)
        var actions: [TransportAction] = []
        wc.onCueAction = { actions.append($0) }
        let table = wc.sidebar.activeTable
        let cell = try XCTUnwrap(table.view(atColumn: 0, row: 0, makeIfNecessary: true) as? ActiveCueCell)
        let button = cell.pauseButton
        XCTAssertEqual(button.cue, Self.intro)
        let at = button.convert(NSPoint(x: button.bounds.midX, y: button.bounds.midY), to: nil)
        func event(_ type: NSEvent.EventType) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                    context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        // While the button is held, its cell takes another cue's row, as a reused cell does: the cell
        // tracking the press does that first.
        let sidebar = wc.sidebar
        let tracking = ReusingCell()
        tracking.onTrack = { sidebar.fill(cell, Self.rain) }
        tracking.target = button.target
        tracking.action = button.action
        tracking.isBordered = false
        button.cell = tracking
        window.postEvent(try event(.leftMouseUp), atStart: false)
        button.mouseDown(with: try event(.leftMouseDown))
        XCTAssertTrue(tracking.tracked, "the button was held while the cell was reused")
        XCTAssertEqual(button.cue, Self.rain, "the cell was reused while the button was held")
        XCTAssertEqual(actions, [.pause(cue: Self.intro)], "the press was on Intro")
    }

    func testWindowForwardsCueActionsToItsOwner() async throws {
        let wc = try await make()
        var actions: [TransportAction] = []
        wc.onCueAction = { actions.append($0) }
        let cell = try XCTUnwrap(
            wc.sidebar.activeTable.view(atColumn: 0, row: 0, makeIfNecessary: true) as? ActiveCueCell)
        cell.panicButton.performClick(nil)
        XCTAssertEqual(actions, [.panicCue(cue: Self.intro)])
    }

    /// Flow: Intro loops until devamped; on its third pass the cue list's Duration cell and the real Active
    /// Cues row show the same time gone, and the row the time left in the pass.
    func testALoopingAudioCueOnItsThirdPassShowsTheSameTimeInTheCellAndInActiveCues() async throws {
        let wired = try await Rig.open("Demo")
        let wc = WorkspaceWindowController(store: wired.store)
        defer { wc.window?.close() }
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(x: 0, y: 0, width: 1100, height: 700), display: true)
        wc.setVisible(.sidebar, true)
        wc.sidebar.tabs.selectedSegment = 1
        wc.sidebar.tabs.performClick(nil)
        guard case .success = await wired.store.transport(.start(cue: Self.intro)) else {
            return XCTFail("start Intro")
        }
        try await wired.advance(0.5)
        await assertEventually {
            wired.store.progress[Self.intro] != nil && wired.store.mediaDurations[Self.intro]?.file != nil
        }
        let pass = try XCTUnwrap(wired.store.mediaDurations[Self.intro]?.file)
        try await wired.advance(2 * pass + 1)
        await assertEventually { wc.sidebar.activeCues == [Self.intro] }
        let outline = wc.cueList.outlineView
        let node = try XCTUnwrap(wc.cueList.node(Self.intro))
        let column = outline.column(withIdentifier: NSUserInterfaceItemIdentifier("duration"))
        let cell = try XCTUnwrap(
            outline.view(atColumn: column, row: outline.row(forItem: node), makeIfNecessary: true) as? CueCell)
        let shown = try XCTUnwrap(CueTime.parse(cell.label.stringValue), "the Duration cell: \(cell.label.stringValue)")
        XCTAssertEqual(shown, 2 * pass + 1.5, accuracy: 0.3, "the cell counts the whole time gone through the passes")
        let row = try XCTUnwrap(
            wc.sidebar.activeTable.view(atColumn: 0, row: 0, makeIfNecessary: true) as? ActiveCueCell)
        XCTAssertTrue(
            row.times.stringValue.hasPrefix(CueTime.running(shown)),
            "Active Cues \(row.times.stringValue) vs the cell \(cell.label.stringValue)")
        XCTAssertTrue(row.times.stringValue.contains("  -"), "with the time left in the pass: \(row.times.stringValue)")
        XCTAssertEqual(
            row.bar.doubleValue, shown.truncatingRemainder(dividingBy: pass) / pass, accuracy: 0.01,
            "the bar is how far through the pass it is")
    }

    // MARK: How the two tabs are drawn

    /// The tree's row for `id` in `side`, laid out (the list must be open).
    private func treeCell(_ side: SidebarViewController, _ id: ModelID) throws -> CueListNameCell {
        let row = try XCTUnwrap(
            side.listRows.firstIndex { if case .cue(_, let c, _) = $0 { return c == id } else { return false } })
        let cell = try XCTUnwrap(side.listTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? CueListNameCell)
        cell.layoutSubtreeIfNeeded()
        return cell
    }

    /// The scroll view round `table`, laid out with legacy scroll bars (the kind some Macs always show) so a
    /// shown bar is one AppKit kept.
    private func tiled(_ side: SidebarViewController, _ table: NSTableView) throws -> NSScrollView {
        let scroll = try XCTUnwrap(table.enclosingScrollView)
        scroll.scrollerStyle = .legacy
        side.view.layoutSubtreeIfNeeded()
        scroll.tile()
        scroll.reflectScrolledClipView(scroll.contentView)
        return scroll
    }

    private func barShown(_ scroll: NSScrollView) -> Bool { scroll.verticalScroller.map { !$0.isHidden } ?? false }

    /// The main list open in the tree: each cue's row shows the mark the cue list shows for it, in its colour,
    /// at the list's 16 pt, inside the row; a cue that stops loses its mark.
    func testListsTabAListExpandedCuesRunningPausedBrokenEachCueRowShowsTheStatusIconTheMainListShows() async throws {
        let wc = try await make()
        let side = wc.sidebar
        wc.setVisible(.sidebar, true)
        wc.window?.layoutIfNeeded()
        side.setOpen(true, list: Self.main)
        let expected: [(ModelID, WireCueState)] = [
            (Self.intro, .running), (Self.rain, .paused), (Self.door, .loaded), (TestSnapshots.radio, .broken),
        ]
        for (id, state) in expected {
            let style = CueStateStyle.style(for: state)
            XCTAssertEqual(wc.cueList.displayState(id).state, state, "the main list shows \(state)")
            let cell = try treeCell(side, id)
            XCTAssertFalse(cell.stateMark.isHidden, "\(state) has a mark")
            XCTAssertEqual(cell.stateMark.accessibilityLabel(), style.label)
            XCTAssertEqual(cell.markColour, style.tint, "drawn in the list's colour for \(state)")
            XCTAssertEqual(cell.stateMark.frame.size, NSSize(width: 16, height: 16), "legible: the list's size")
            XCTAssertTrue(cell.bounds.contains(cell.stateMark.frame), "inside its row")
            XCTAssertLessThanOrEqual(cell.stateMark.frame.maxX, cell.disclosure.frame.minX, "clear of the text")
        }
        XCTAssertGreaterThanOrEqual(side.listTable.rowHeight, 16, "the row is as tall as the mark")
        try state(Self.intro, "idle")
        XCTAssertTrue(try treeCell(side, Self.intro).stateMark.isHidden, "a cue that stops loses its mark")
        try state(Self.door, "running")
        XCTAssertEqual(try treeCell(side, Self.door).stateMark.accessibilityLabel(), loc("cue.state.running"))
    }

    /// A paused cue: its mark in the tree is the caution yellow (white only on a highlighted row, as the cue
    /// list draws it), its Active Cues bar is yellow, and while a cue plays the Pause All face is that yellow
    /// with its picture drawn dark, never white.
    func testAPausedCueInEitherTabTheIconOnItsYellowBackgroundIsDrawnDarkNotWhite() async throws {
        let wc = try await make()
        let side = wc.sidebar
        wc.setVisible(.sidebar, true)
        wc.window?.layoutIfNeeded()
        let pause = try XCTUnwrap(side.transportButtons[AX.transportPause] as? TransportButton)
        XCTAssertEqual(pause.plate, MarkColour.caution, "Intro plays: Pause All is yellow")
        XCTAssertEqual(pause.contentTintColor, MarkColour.onCaution, "its picture is dark")
        let resume = try XCTUnwrap(side.transportButtons[AX.transportResume] as? TransportButton)
        XCTAssertEqual(resume.plate, NSColor.systemGreen, "Rain is paused: Resume All is green")
        XCTAssertEqual(resume.contentTintColor, MarkColour.onCaution, "its picture is dark too")
        side.setOpen(true, list: Self.main)
        let cell = try treeCell(side, Self.rain)
        XCTAssertEqual(cell.markColour, MarkColour.caution)
        cell.backgroundStyle = .emphasized
        XCTAssertEqual(cell.markColour, .alternateSelectedControlTextColor, "on the highlight, as the list")
        cell.backgroundStyle = .normal
        try receive(#"{"type":"progress","items":[{"cue":"\#(Self.rain)","elapsed":2.5,"remaining":7.5}]}"#)
        let row = ActiveCueCell()
        side.fill(row, Self.rain)
        XCTAssertEqual(row.bar.fill, MarkColour.caution, "a paused cue's bar is yellow")
        try state(Self.intro, "idle")
        XCTAssertNil(pause.plate, "nothing plays: no yellow face")
        XCTAssertNil(pause.contentTintColor)
    }

    /// Rows that fit: no scroll bar on either tab; rows that do not: the bar appears.
    func testBothTabsWithRowsThatFitNoScrollBarRowsOverflowScrollBarAppears() async throws {
        _ = try await make()
        side.showTab(0)
        XCTAssertFalse(barShown(try tiled(side, side.listTable)), "two lists fit")
        let more = (2..<40).map { #"{"type":"cue_list","id":"more-\#($0)","name":"More \#($0)","index":\#($0)}"# }
        try model(upserts: more.joined(separator: ","))
        side.listTable.reloadData()
        XCTAssertTrue(barShown(try tiled(side, side.listTable)), "forty lists overflow")
        side.showTab(1)
        try state(Self.door, "running")
        XCTAssertEqual(side.activeCues.count, 3)
        XCTAssertFalse(barShown(try tiled(side, side.activeTable)), "three active cues fit")
        side.view.frame = NSRect(x: 0, y: 0, width: 280, height: 250)
        XCTAssertTrue(barShown(try tiled(side, side.activeTable)), "a shorter sidebar overflows")
    }

    /// Both tabs band their rows in alternating colours, edge to edge, as the cue list does.
    func testBothTabsRowsAlternateBackgroundColoursLikeTheMainCueList() async throws {
        let wc = try await make()
        let list = wc.cueList.outlineView
        XCTAssertTrue(list.usesAlternatingRowBackgroundColors)
        for table in [wc.sidebar.listTable, wc.sidebar.activeTable] {
            XCTAssertTrue(table.usesAlternatingRowBackgroundColors)
            if #available(macOS 11.0, *) { XCTAssertEqual(table.style, list.style, "full width, as the list") }
            XCTAssertEqual(table.enclosingScrollView?.borderType, NSBorderType.noBorder)
        }
    }

    /// Nothing running, the sidebar at its least width: the note wraps inside the Active Cues pane and every
    /// line of it is drawn.
    func testActiveCuesTabNothingRunningTheEmptyStateTextWrapsInsideThePaneAtTheNarrowestSidebarWidth()
        async throws
    {
        _ = try await make()
        side.view.frame = NSRect(x: 0, y: 0, width: SidebarViewController.minWidth, height: 600)
        side.showTab(1)
        try state(Self.intro, "idle")
        try state(Self.rain, "idle")
        side.view.layoutSubtreeIfNeeded()
        let note = side.activeEmptyNote
        XCTAssertFalse(note.isHidden)
        let pane = try XCTUnwrap(side.activeTable.enclosingScrollView)
        let noteFrame = note.convert(note.bounds, to: side.view)
        XCTAssertTrue(pane.convert(pane.bounds, to: side.view).contains(noteFrame), "\(noteFrame) inside the pane")
        let cell = try XCTUnwrap(note.cell)
        let needed = cell.cellSize(forBounds: NSRect(x: 0, y: 0, width: note.bounds.width, height: 10_000))
        XCTAssertLessThanOrEqual(needed.height, note.bounds.height + 0.5, "no line is clipped")
        let oneLine = cell.cellSize(forBounds: NSRect(x: 0, y: 0, width: 10_000, height: 10_000))
        XCTAssertGreaterThan(oneLine.width, note.bounds.width, "the sentence is wider than the pane")
        XCTAssertGreaterThan(note.bounds.height, oneLine.height * 1.5, "so it wraps")
    }

    /// A running cue's Active Cues row: a thin green bar for its progress across the row's foot, the rest of
    /// the row unfilled.
    func testActiveCuesTabACueRunningAThinProgressBarInTheRowNotTheWholeRowFilled() async throws {
        _ = try await make()
        side.showTab(1)
        try receive(#"{"type":"progress","items":[{"cue":"\#(Self.intro)","elapsed":3,"remaining":7}]}"#)
        let row = try XCTUnwrap(side.activeCues.firstIndex(of: Self.intro))
        let cell = try XCTUnwrap(side.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell)
        cell.frame = NSRect(x: 0, y: 0, width: 280, height: 64)
        cell.layoutSubtreeIfNeeded()
        XCTAssertEqual(cell.bar.fill, .systemGreen, "playing: green")
        XCTAssertEqual(cell.bar.doubleValue, 0.3, accuracy: 0.001)
        XCTAssertEqual(cell.bar.frame.height, ActiveCueBar.height, accuracy: 0.5)
        XCTAssertLessThanOrEqual(cell.bar.frame.height, 6, "a thin bar")
        XCTAssertGreaterThan(cell.bar.frame.width, 150, "across the row")
        XCTAssertTrue(cell.bounds.contains(cell.bar.convert(cell.bar.bounds, to: cell)), "inside the row")
    }

    /// More lists than the tab shows, scrolled to the top: New List scrolls to the new list at the end and
    /// selects it.
    func testListsTabScrolledWithMoreListsThanFitNewListTheTabScrollsToShowAndSelectTheNewList() async throws {
        let wired = try await Rig.open()
        let wc = WorkspaceWindowController(store: wired.store)
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(x: 0, y: 0, width: 1100, height: 700), display: false)
        wc.setVisible(.sidebar, true)
        window.layoutIfNeeded()
        for i in 1..<30 {
            let sent = await wired.store.send(
                command: .addCueList(id: ModelID(UUID().uuidString.lowercased()), name: "More \(i)", index: i))
            guard case .success = sent else { return XCTFail("add list \(i)") }
        }
        await assertEventually { wc.sidebar.listTable.numberOfRows == 30 }
        let table = wc.sidebar.listTable
        table.scrollRowToVisible(0)
        func visible(_ row: Int) -> Bool { table.rows(in: table.visibleRect).contains(row) }
        XCTAssertFalse(visible(29), "the last list is out of view")
        wc.sidebar.newListButton.performClick(nil)
        await assertEventually("the new list is shown") {
            wired.store.model?.cueLists.count == 31 && wc.cueList.listID == wired.store.model?.cueLists.last?.id
        }
        XCTAssertEqual(table.selectedRow, 30, "the new list's row is selected")
        XCTAssertTrue(visible(30), "and scrolled into view")
    }

    // MARK: Lists put in another order by dragging them

    /// The drag of the sidebar row of `list`, held at `y` points down the lists' table.
    private func listDrag(_ r: ListMenuRig, _ list: ModelID, atY y: CGFloat) throws -> ToolbarDrag {
        let at = try XCTUnwrap(r.side.lists.firstIndex { $0.id == list })
        let row = try XCTUnwrap(r.side.listRows.firstIndex(of: .list(at)))
        let table = r.side.listTable
        let item = try XCTUnwrap(r.side.tableView(table, pasteboardWriterForRow: row) as? NSPasteboardItem)
        return ToolbarDrag(item, from: table, at: table.convert(NSPoint(x: 40, y: y), to: nil))
    }

    /// The table's answer to `drag` as AppKit asks for it, and whether it then took the drop.
    @discardableResult
    private func drop(_ r: ListMenuRig, _ drag: ToolbarDrag) -> (shown: NSDragOperation, taken: Bool) {
        let table = r.side.listTable
        let shown = r.side.tableView(table, validateDrop: drag, proposedRow: 0, proposedDropOperation: .on)
        return (shown, r.side.tableView(table, acceptDrop: drag, row: 0, dropOperation: .above))
    }

    /// `listMenuRig` with the empty cart "Spots" after its lists, its sidebar shown and laid out.
    private func threeLists() async throws -> (r: ListMenuRig, spots: ModelID) {
        let r = try await listMenuRig()
        let spots = ModelID(UUID().uuidString.lowercased())
        let sent = await r.wired.store.send(
            command: .addCart(id: spots, name: "Spots", index: 2, grid: CartGrid(rows: 4, columns: 4)))
        guard case .success = sent else { throw TestEngineError.refused("add cart") }
        let window = try XCTUnwrap(r.wc.window)
        window.setFrame(NSRect(x: 0, y: 0, width: 1100, height: 700), display: false)
        r.wc.setVisible(.sidebar, true)
        window.layoutIfNeeded()
        await assertEventually { r.side.lists.count == 3 && r.side.listTable.numberOfRows == 3 }
        return (r, spots)
    }

    private func order(_ r: ListMenuRig) -> [ModelID] { r.wired.store.model?.cueLists.map(\.id) ?? [] }

    /// The top of the row of the list at `at`.
    private func top(_ r: ListMenuRig, _ at: Int) throws -> CGFloat {
        r.side.listTable.rect(ofRow: try XCTUnwrap(r.side.listRows.firstIndex(of: .list(at)))).minY
    }

    /// A list or cart is dragged up or down to where the line shows, the ends too: one undo step. The list
    /// on screen, its highlight, the playheads, GO's list and what plays stay.
    func testAListIsDraggedToAnotherPlaceInTheSidebar() async throws {
        let (r, spots) = try await threeLists()
        let store = r.wired.store
        let cue = try XCTUnwrap(store.model?.cueLists.first?.cues.first).id
        guard case .success = await store.transport(.start(cue: cue)) else { return XCTFail("start") }
        try await r.wired.advance(0.2)
        await assertEventually { store.cueStates[cue]?.state.isActive == true }
        let (heads, go, shown) = (store.engineHeads, store.goList, r.wc.cueList.listID)
        func kept(line: UInt = #line) {
            XCTAssertEqual(store.engineHeads, heads, line: line)
            XCTAssertEqual(store.goList, go, line: line)
            XCTAssertEqual(r.wc.cueList.listID, shown, line: line)
            XCTAssertEqual(store.cueStates[cue]?.state.isActive, true, line: line)
        }
        // Up to the top, above the first row's middle.
        let up = try listDrag(r, spots, atY: 2)
        XCTAssertEqual(r.side.listPlace(atY: 2)?.row, 0, "the line is above the first row")
        let first = drop(r, up)
        XCTAssertEqual(first.shown, .move)
        XCTAssertTrue(first.taken)
        await assertEventually { self.order(r) == [spots, r.main, r.second] }
        await assertEventually { r.side.lists.map(\.id) == [spots, r.main, r.second] }
        let selected = r.side.listTable.selectedRow
        XCTAssertEqual(r.side.listRows[selected], .list(1), "the list on screen is highlighted in its new row")
        kept()
        // Down one, then to the end, in the empty room under the last row.
        XCTAssertTrue(drop(r, try listDrag(r, spots, atY: try top(r, 2) + 2)).taken)
        await assertEventually { r.side.lists.map(\.id) == [r.main, spots, r.second] }
        XCTAssertTrue(drop(r, try listDrag(r, r.main, atY: try top(r, 2) + 60)).taken)
        await assertEventually { r.side.lists.map(\.id) == [spots, r.second, r.main] }
        kept()
        // Each was one step.
        await r.wc.editor.undo()
        await assertEventually { self.order(r) == [r.main, spots, r.second] }
        await r.wc.editor.undo()
        await assertEventually { self.order(r) == [spots, r.main, r.second] }
        await r.wc.editor.undo()
        await assertEventually { self.order(r) == [r.main, r.second, spots] }
        kept()
    }

    /// Dropped where it stands a list is no edit; nor is the drag of another table or of anything but a list
    /// taken, nor one held as Show Mode comes on, in which none begins.
    func testACarriedListThatLandsNowhereChangesNothing() async throws {
        let (r, spots) = try await threeLists()
        let (before, revision) = (order(r), r.wired.store.revision)
        let row = try top(r, 1)
        for y in [row + 2, row + 18] {
            XCTAssertFalse(drop(r, try listDrag(r, r.second, atY: y)).taken, "where it stands")
        }
        let item = NSPasteboardItem()
        item.setString(spots.raw, forType: SidebarViewController.listDragType)
        let foreign = drop(r, ToolbarDrag(item, from: NSTableView(), at: r.side.listTable.convert(.zero, to: nil)))
        XCTAssertEqual(foreign.shown, [], "another workspace's list can have the same id")
        XCTAssertFalse(foreign.taken)
        XCTAssertEqual(
            r.side.listTable.registeredDraggedTypes, [SidebarViewController.listDragType],
            "neither a cue nor a file is taken")
        let held = try listDrag(r, spots, atY: 2)
        r.wc.setShowMode(true)
        await assertEventually { r.side.listEditLocked }
        let late = drop(r, held)
        XCTAssertEqual(late.shown, [])
        XCTAssertFalse(late.taken)
        XCTAssertNil(r.side.tableView(r.side.listTable, pasteboardWriterForRow: 0), "none begins in Show Mode")
        try await r.wired.advance(0.1)
        XCTAssertEqual(order(r), before)
        XCTAssertEqual(r.wired.store.revision, revision)
    }

    /// An open list goes with the cues shown under it: a place is above it or below its last cue, never
    /// between them.
    func testAListIsPutAboveOrBelowAnOpenListNeverInIt() async throws {
        let (r, spots) = try await threeLists()
        r.side.setOpen(true, list: r.main)
        let rows = r.side.listRows.count - 3
        XCTAssertGreaterThan(rows, 2, "the first list's cues are shown")
        let last = try top(r, 1)
        for (y, row) in [(CGFloat(22), 0), (last - 6, rows + 1)] {
            XCTAssertEqual(r.side.listPlace(atY: y)?.row, row)
        }
        XCTAssertTrue(drop(r, try listDrag(r, spots, atY: last - 6)).taken)
        await assertEventually { r.side.lists.map(\.id) == [r.main, spots, r.second] }
        XCTAssertTrue(drop(r, try listDrag(r, r.main, atY: try top(r, 2) + 60)).taken)
        await assertEventually { r.side.lists.map(\.id) == [spots, r.second, r.main] }
        XCTAssertTrue(r.side.openLists.contains(r.main), "it stays open")
    }

    /// Another person's edits while a list is carried: it goes where it is held among the lists there are
    /// now, and one deleted meanwhile goes nowhere.
    func testTheListsChangeWhileOneIsCarried() async throws {
        let (r, spots) = try await threeLists()
        let drag = try listDrag(r, spots, atY: try top(r, 1))
        let preset = ModelID(UUID().uuidString.lowercased())
        guard case .success = await r.wired.store.send(command: .addCueList(id: preset, name: "Preset", index: 0))
        else { return XCTFail("add list") }
        await assertEventually { r.side.listTable.numberOfRows == 4 }
        XCTAssertTrue(drop(r, drag).taken)
        await assertEventually { r.side.lists.map(\.id) == [preset, spots, r.main, r.second] }
        let gone = try listDrag(r, spots, atY: 2)
        guard case .success = await r.wired.store.send(command: .removeCueList(id: spots)) else {
            return XCTFail("remove")
        }
        await assertEventually { r.side.lists.count == 3 }
        let result = drop(r, gone)
        XCTAssertEqual(result.shown, [])
        XCTAssertFalse(result.taken)
    }

    /// More lists than fit in the least window: a list dropped at the end stays in view there, the tab does
    /// not go back to the list on screen, and a place out of view takes nothing.
    func testAListDroppedAtTheEndOfALongTabLeavesTheTabWhereItIs() async throws {
        let (r, spots) = try await threeLists()
        for i in 0..<30 {
            let id = ModelID(UUID().uuidString.lowercased())
            guard case .success = await r.wired.store.send(command: .addCueList(id: id, name: "More \(i)", index: 3))
            else { return XCTFail("add list \(i)") }
        }
        let window = try XCTUnwrap(r.wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: false)
        window.layoutIfNeeded()
        let table = r.side.listTable
        await assertEventually { table.numberOfRows == 33 }
        table.scrollRowToVisible(0)
        XCTAssertNil(r.side.listPlace(atY: try top(r, 32) + 20), "the end is out of view")
        table.scrollRowToVisible(32)
        let end = try listDrag(r, spots, atY: try top(r, 32) + 19)
        // The window may draw the new order before the sidebar has heard of it: nobody says who is told first.
        let drawers = (0..<30).map { _ in r.wired.store.changes.sink { _ in r.side.syncSelection() } }
        defer { for drawer in drawers { drawer.cancel() } }
        XCTAssertTrue(drop(r, end).taken)
        await assertEventually { r.side.lists.last?.id == spots }
        XCTAssertTrue(table.rows(in: table.visibleRect).contains(32), "the dropped list is still in view")
        XCTAssertEqual(r.side.listRows[table.selectedRow], .list(0), "the list on screen is highlighted")
    }

    // MARK: Delete a list (the list menu) and the rest of the list menu

    /// The demo show's one list plus an empty "Second", on the real engine, and the window's sidebar
    /// with every alert answered by the test (`answer`) and recorded in `alerts`.
    private struct ListMenuRig {
        let wired: Rig
        let wc: WorkspaceWindowController
        let side: SidebarViewController
        let main: ModelID
        let second: ModelID
        let pasteboard: NSPasteboard
        let alerts: AlertLog
    }

    @MainActor
    final class AlertLog {
        var shown: [NSAlert] = []
        var answer: NSApplication.ModalResponse = .alertFirstButtonReturn
        var titles: [String] { shown.map(\.messageText) }
        var texts: [String] { shown.map(\.informativeText) }
    }

    private func listMenuRig() async throws -> ListMenuRig {
        let wired = try await Rig.open()
        let wc = WorkspaceWindowController(store: wired.store)
        let side = try XCTUnwrap(wc.sidebar)
        let main = try XCTUnwrap(wired.store.model?.cueLists.first?.id)
        let second = ModelID(UUID().uuidString.lowercased())
        guard case .success = await wired.store.send(command: .addCueList(id: second, name: "Second", index: 1))
        else { throw TestEngineError.refused("add list") }
        await assertEventually { side.lists.count == 2 }
        let pb = NSPasteboard(name: NSPasteboard.Name("dev.openlab.test.\(UUID().uuidString)"))
        pb.clearContents()
        side.pasteboard = pb
        let log = AlertLog()
        side.presentAlert = { alert in
            log.shown.append(alert)
            return log.answer
        }
        return ListMenuRig(wired: wired, wc: wc, side: side, main: main, second: second, pasteboard: pb, alerts: log)
    }

    /// Puts the first cue of the demo list into "Second" through the list menu's own Copy and Paste.
    private func giveSecondOneCue(_ r: ListMenuRig) async throws {
        let first = try XCTUnwrap(r.wired.store.model?.cueLists.first?.cues.first)
        XCTAssertTrue(CueEditor.copyCues([first], showPath: nil, to: r.pasteboard))
        await r.side.paste(into: r.second)
        await assertEventually { r.wired.store.model?.cueLists.last?.cues.count == 1 }
    }

    /// The item of the list menu for row `row`, as a right-click on it builds the menu.
    private func menuItem(_ r: ListMenuRig, row: Int, _ item: SidebarViewController.ListMenuItem) throws
        -> NSMenuItem
    {
        let menu = NSMenu()
        r.side.prepareListMenu(menu, row: row)
        let all = menu.items.flatMap { [$0] + ($0.submenu?.items ?? []) }
        return try XCTUnwrap(all.first { !$0.isSeparatorItem && $0.tag == item.rawValue }, "\(item)")
    }

    /// Chooses `item` as a click on it does: the menu runs the item's own action on its target.
    private func choose(_ r: ListMenuRig, row: Int, _ item: SidebarViewController.ListMenuItem) async throws {
        let menu = NSMenu()
        r.side.prepareListMenu(menu, row: row)
        let all = menu.items.flatMap { [$0] + ($0.submenu?.items ?? []) }
        let entry = try XCTUnwrap(all.first { !$0.isSeparatorItem && $0.tag == item.rawValue }, "\(item)")
        XCTAssertTrue(entry.isEnabled, "\(item) is on")
        let parent = menu.items.first { $0.submenu?.items.contains(entry) == true }?.submenu ?? menu
        parent.performActionForItem(at: parent.index(of: entry))
        // The action starts a task: let it run.
        for _ in 0..<50 { await Task.yield() }
    }

    /// A list with 1 cue, row menu Delete: a confirmation names the list and says 1 cue will be
    /// deleted; Cancel leaves everything as it was.
    func testDeleteAListWithOneCueAsksNamingTheListAndTheCueCountAndCancelLeavesEverything() async throws {
        let r = try await listMenuRig()
        try await giveSecondOneCue(r)
        r.alerts.answer = .alertSecondButtonReturn
        let sentBefore = r.wired.wire.commands.count
        try await choose(r, row: 1, .delete)
        XCTAssertEqual(r.alerts.titles, [String(format: loc("sidebar.list.delete.prompt"), "Second")])
        XCTAssertEqual(r.alerts.texts, [loc("sidebar.list.delete.one")])
        XCTAssertEqual(
            r.alerts.shown.first?.buttons.map(\.title), [loc("sidebar.list.delete.ok"), loc("edit.cancel")])
        XCTAssertEqual(r.wired.wire.commands.count, sentBefore, "Cancel sends nothing")
        XCTAssertEqual(r.wired.store.model?.cueLists.map(\.id), [r.main, r.second])
        XCTAssertEqual(r.wired.store.model?.cueLists.last?.cues.count, 1)
    }

    /// Delete: the list and its cue are gone; Undo brings both back (one step).
    func testDeleteAListWithOneCueRemovesItAndUndoBringsBackTheListAndItsCue() async throws {
        let r = try await listMenuRig()
        try await giveSecondOneCue(r)
        let cue = try XCTUnwrap(r.wired.store.model?.cueLists.last?.cues.first?.id)
        try await choose(r, row: 1, .delete)
        await assertEventually { r.wired.store.model?.cueLists.map(\.id) == [r.main] }
        XCTAssertNil(r.wired.store.model?.cue(cue), "the cue went with its list")
        guard case .success = await r.wired.store.undo() else { return XCTFail("undo") }
        await assertEventually { r.wired.store.model?.cueLists.map(\.id) == [r.main, r.second] }
        XCTAssertEqual(r.wired.store.model?.cueLists.last?.cues.count, 1)
        XCTAssertNotNil(r.wired.store.model?.cue(cue))
        guard case .success = await r.wired.store.redo() else { return XCTFail("redo") }
        await assertEventually { r.wired.store.model?.cueLists.map(\.id) == [r.main] }
        guard case .success = await r.wired.store.undo() else { return XCTFail("second undo") }
        await assertEventually { r.wired.store.model?.cueLists.count == 2 }
        XCTAssertEqual(r.wired.store.model?.cueLists.last?.cues.count, 1)
    }

    /// The shown list holds the selected cue and is deleted: the cue list shows another list, so the
    /// inspector stops showing the cue, also after Undo (it never edits a cue from a list not on screen).
    func testDeletingTheShownListWithTheSelectedCueClearsTheInspectorAndUndoKeepsItInStep() async throws {
        let r = try await listMenuRig()
        let cue = try XCTUnwrap(r.wired.store.model?.cueLists.first?.cues.first?.id)
        r.wc.cueList.selectAsUser([cue])
        XCTAssertEqual(r.wc.inspector.selection, [cue])
        try await choose(r, row: 0, .delete)
        await assertEventually { r.wired.store.model?.cueLists.map(\.id) == [r.second] }
        XCTAssertEqual(r.wc.cueList.selectedIDs(), [])
        XCTAssertEqual(r.wc.inspector.selection, [], "the inspector shows nothing from the deleted list")
        guard case .success = await r.wired.store.undo() else { return XCTFail("undo") }
        await assertEventually { r.wired.store.model?.cueLists.count == 2 }
        XCTAssertEqual(r.wc.inspector.selection, r.wc.cueList.selectedIDs(), "the inspector shows what the list shows")
    }

    /// An empty list, Delete: the same confirmation, with no cue count, then it is deleted.
    func testDeleteAnEmptyListAsksWithoutACountAndDeletesIt() async throws {
        let r = try await listMenuRig()
        try await choose(r, row: 1, .delete)
        XCTAssertEqual(r.alerts.titles, [String(format: loc("sidebar.list.delete.prompt"), "Second")])
        XCTAssertEqual(r.alerts.texts, [loc("sidebar.list.delete.empty")])
        await assertEventually { r.wired.store.model?.cueLists.map(\.id) == [r.main] }
    }

    /// A list with a running cue, Delete: the cue stops, the list goes, and no warning or error alert shows.
    func testDeleteAListWithARunningCueStopsTheCueWithoutAnErrorAlert() async throws {
        let r = try await listMenuRig()
        var notices: [String] = []
        r.side.onNotice = { notices.append($0) }
        let running = TestSnapshots.intro
        guard case .success = await r.wired.store.go(list: r.main) else { return XCTFail("go") }
        try await r.wired.advance(0.05)
        await assertEventually { r.wired.store.cueStates[running]?.state == .running }
        try await choose(r, row: 0, .delete)
        await assertEventually { r.wired.store.model?.cueLists.map(\.id) == [r.second] }
        try await r.wired.advance(0.05)
        XCTAssertNotEqual(r.wired.store.cueStates[running]?.state, .running, "the cue stopped")
        XCTAssertEqual(r.alerts.shown.count, 1, "only the confirmation")
        XCTAssertEqual(notices, [], "no error alert")
        XCTAssertNil(r.wc.window?.attachedSheet)
    }

    /// The last remaining list cannot be deleted; no internal id is ever shown.
    func testTheLastListCannotBeDeletedAndNoIdIsShown() async throws {
        let r = try await listMenuRig()
        await r.side.confirmAndDelete(list: r.second)
        await assertEventually { r.wired.store.model?.cueLists.map(\.id) == [r.main] }
        var notices: [String] = []
        r.side.onNotice = { notices.append($0) }
        let alertsBefore = r.alerts.shown.count
        XCTAssertFalse(try menuItem(r, row: 0, .delete).isEnabled, "greyed")
        XCTAssertFalse(try menuItem(r, row: 0, .cut).isEnabled)
        await r.side.confirmAndDelete(list: r.main)
        await r.side.delete(list: r.main)
        XCTAssertEqual(r.alerts.shown.count, alertsBefore, "nothing is asked")
        XCTAssertEqual(notices, [])
        XCTAssertEqual(r.wired.store.model?.cueLists.map(\.id), [r.main])
    }

    /// Delete counts a group's children as cues the list holds.
    func testTheCueCountOfAListCountsGroupChildren() throws {
        let child = TestSnapshots.cueJSON(
            id: "00000000-0000-0000-0000-0000000000a1", number: nil, name: "c", kind: .object(["type": .string("memo")])
        )
        let group = TestSnapshots.cueJSON(
            id: "00000000-0000-0000-0000-0000000000a2", number: nil, name: "g", kind: TestSnapshots.groupKind([child]))
        let cue = try Cue(json: group)
        XCTAssertEqual(SidebarViewController.cueCount(CueList(id: "l", name: "L", cues: [cue])), 2)
    }

    /// Show Mode: Delete, Cut, Paste and Rename are greyed; Copy and Warnings stay.
    func testListMenuEditingItemsAreGreyInShowMode() async throws {
        let r = try await listMenuRig()
        try await giveSecondOneCue(r)
        r.wc.setShowMode(true)
        await assertEventually { r.side.listEditLocked }
        for item in [SidebarViewController.ListMenuItem.rename, .cut, .paste, .delete] {
            XCTAssertFalse(try menuItem(r, row: 1, item).isEnabled, "\(item)")
        }
        XCTAssertTrue(try menuItem(r, row: 1, .copy).isEnabled)
        XCTAssertTrue(try menuItem(r, row: 1, .warnings).isEnabled)
    }

    /// Paste greys with nothing on the window's cue clipboard, the same board the row menu reads: the
    /// window sets one board for the editor, the cue list and the sidebar.
    func testListMenuPasteFollowsTheWindowsCueClipboard() async throws {
        let r = try await listMenuRig()
        let board = NSPasteboard(name: NSPasteboard.Name("dev.openlab.test.\(UUID().uuidString)"))
        board.clearContents()
        r.wc.cuePasteboard = board
        XCTAssertTrue(r.side.pasteboard === board)
        XCTAssertFalse(try menuItem(r, row: 1, .paste).isEnabled, "nothing to paste")
        XCTAssertTrue(r.wc.cueList.pasteboard === board)
    }

    /// An empty cue list has nothing to open: no disclosure arrow; a list with cues has one.
    func testEmptyListShowsNoDisclosureArrow() async throws {
        let r = try await listMenuRig()
        func arrow(_ row: Int) throws -> Bool {
            let cell = try XCTUnwrap(
                r.side.tableView(r.side.listTable, viewFor: nil, row: row) as? CueListNameCell)
            return !cell.disclosure.isHidden
        }
        XCTAssertTrue(try arrow(0), "a list with cues")
        XCTAssertFalse(try arrow(1), "an empty list")
        try await giveSecondOneCue(r)
        await assertEventually { (try? arrow(1)) == true }
    }

    /// The right-click menu of a list: its name, an Edit submenu, open in a window of its own, cut, copy,
    /// paste, paste properties, delete, and the list's warnings (QLab's order, UI map
    /// `context.sidebar-list`, where opening in a window is on for the list already shown too).
    func testListMenuHasTheItemsInOrderWithTheirRules() async throws {
        let r = try await listMenuRig()
        let menu = NSMenu()
        r.side.prepareListMenu(menu, row: 1)
        XCTAssertEqual(
            menu.items.map { $0.isSeparatorItem ? "-" : $0.title },
            [
                "Second", loc("cuelist.menu.edit"), loc("sidebar.list.openInWindow"), "-", loc("menu.edit.cut"),
                loc("menu.edit.copy"),
                loc("menu.edit.paste"), loc("menu.edit.pasteProperties"), loc("sidebar.list.delete"), "-",
                String(format: loc("sidebar.list.warnings"), 0),
            ])
        XCTAssertEqual(menu.items.first?.isEnabled, false, "the name is a title")
        XCTAssertEqual(
            menu.items[1].submenu?.items.map(\.title), [loc("sidebar.list.rename")], "a list has only a name to edit")
        let enabled = menu.items.dropFirst().filter { !$0.isSeparatorItem }.map(\.isEnabled)
        // Edit, Open in New Window, Cut (empty list), Copy (empty), Paste (nothing copied), Paste Properties,
        // Delete, Warnings.
        XCTAssertEqual(enabled, [true, true, false, false, false, false, true, true])
        let none = NSMenu()
        r.side.prepareListMenu(none, row: -1)
        XCTAssertTrue(none.items.isEmpty, "a click on no list shows no menu")
    }

    /// Copy puts the list's cues on the pasteboard; Paste into another list adds copies, one undo step.
    func testListMenuCopyAndPasteMoveTheCuesBetweenListsInOneUndoStep() async throws {
        let r = try await listMenuRig()
        let count = try XCTUnwrap(r.wired.store.model?.cueLists.first?.cues.count)
        XCTAssertGreaterThan(count, 0)
        try await choose(r, row: 0, .copy)
        XCTAssertNotNil(r.pasteboard.string(forType: CueEditor.pasteType))
        XCTAssertEqual(r.wired.store.model?.cueLists.first?.cues.count, count, "copy changes nothing")
        try await choose(r, row: 1, .paste)
        await assertEventually { r.wired.store.model?.cueLists.last?.cues.count == count }
        XCTAssertEqual(r.wired.store.model?.cueLists.first?.cues.count, count)
        guard case .success = await r.wired.store.undo() else { return XCTFail("undo") }
        await assertEventually { r.wired.store.model?.cueLists.last?.cues.isEmpty == true }
        XCTAssertEqual(r.wired.store.model?.cueLists.first?.cues.count, count)
    }

    /// Cut asks as Delete does, then the list goes and its cues are on the pasteboard; Cancel keeps both.
    func testListMenuCutAsksThenDeletesTheListAndKeepsItsCuesOnThePasteboard() async throws {
        let r = try await listMenuRig()
        try await giveSecondOneCue(r)
        r.pasteboard.clearContents()
        r.alerts.answer = .alertSecondButtonReturn
        try await choose(r, row: 1, .cut)
        XCTAssertEqual(r.alerts.texts, [loc("sidebar.list.delete.one")])
        XCTAssertEqual(r.wired.store.model?.cueLists.count, 2, "Cancel keeps the list")
        XCTAssertNil(r.pasteboard.string(forType: CueEditor.pasteType), "and does not copy")
        r.alerts.answer = .alertFirstButtonReturn
        try await choose(r, row: 1, .cut)
        await assertEventually { r.wired.store.model?.cueLists.count == 1 }
        let text = try XCTUnwrap(r.pasteboard.string(forType: CueEditor.pasteType))
        XCTAssertEqual(CueEditor.decodeClipboard(text)?.count, 1)
    }

    /// The Warnings item counts the list's own warnings and opens the status window on them.
    func testListMenuWarningsCountsThisListsWarningsAndOpensTheWarningsPage() async throws {
        let r = try await listMenuRig()
        // A copy of an audio cue of the demo list, its file gone.
        var cue = try XCTUnwrap(r.wired.store.model?.cueLists.first?.cues.first { $0.kindType == "audio" }).raw
        cue.set("id", .string("00000000-0000-0000-0000-0000000000b1"))
        cue.set("number", .null)
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("media", .string("/nonexistent/openlab-missing.wav"))
        cue.set("kind", kind)
        guard
            case .success = await r.wired.store.send(
                command: .addCue(cue, list: r.second, parent: nil, index: 0))
        else { return XCTFail("add") }
        // The engine checks the file on its next turn.
        for _ in 0..<20 where r.wired.store.problems["00000000-0000-0000-0000-0000000000b1"] == nil {
            try await r.wired.advance(0.1)
        }
        XCTAssertNotNil(r.wired.store.problems["00000000-0000-0000-0000-0000000000b1"], "the file is reported missing")
        XCTAssertEqual(try menuItem(r, row: 1, .warnings).title, String(format: loc("sidebar.list.warnings"), 1))
        // Each list counts its own: the demo list's warnings are not the second list's.
        let own = WarningRows.make(store: r.wired.store).filter { $0.cue != "00000000-0000-0000-0000-0000000000b1" }
            .count
        XCTAssertEqual(try menuItem(r, row: 0, .warnings).title, String(format: loc("sidebar.list.warnings"), own))
        try await choose(r, row: 1, .warnings)
        XCTAssertNotNil(r.wc.existingStatusWindow, "the status window opened")
    }
}

// MARK: - Scrubbing a running cue by its Active Cues row

/// The flows of moving a running cue by its row, on the real engine: the pointer, the press, the drag and
/// the release are mouse events given to the window, and what is read is the row as drawn and what the
/// engine then reports.
@MainActor
final class ScrubFlowTests: XCTestCase {
    private var app: AppController!
    private var engine: TestEngine!
    private var doc: ModelID = "none"
    /// What the sidebar told the show, and the engine's answer to the last of it.
    private var told: [TransportAction] = []
    private var answer: Task<Result<OkBody, EngineError>?, Never>?
    private var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    private var store: WorkspaceStore { wc.store }
    private var side: SidebarViewController { wc.sidebar }

    private nonisolated static func id(_ n: Int) -> ModelID {
        ModelID("00000000-0000-0000-0000-" + String(format: "%012d", 500 + n))
    }
    private static let list: ModelID = "00000000-0000-0000-0000-000000000001"

    override func setUp() async throws {
        engine = try await TestEngine.start()
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) })
        app = AppController(session: session, scheduler: ManualScheduler())
        app.alerts = ScriptedAlerts()
        app.keyWindow = { [unowned self] in app.windows[doc]?.window }
        app.isTextEditing = { false }
        app.beep = {}
        session.start()
        await assertEventually { session.appClient.state == .connected }
        told = []
    }

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        engine?.stopInBackground()
    }

    // MARK: The show

    private static func audio(_ media: String = "media/long.wav", _ more: [String: JSONValue] = [:]) -> JSONValue {
        var kind = TestSnapshots.audioKind(media)
        for (key, value) in more { kind.set(key, value) }
        return kind
    }

    private static func cue(
        _ n: Int, _ name: String, _ kind: JSONValue, preWait: Double = 0, postWait: Double = 0,
        continueMode: String = "do_not_continue"
    ) -> JSONValue {
        var cue = TestSnapshots.cueJSON(
            id: id(n).raw, number: "\(n)", name: name, kind: kind, preWait: preWait, postWait: postWait,
            continueMode: continueMode)
        cue.set("triggers", .object(["hotkey": .null, "osc": .null]))
        cue.set("second_trigger", .string("nothing"))
        cue.set("second_trigger_on_release", .bool(false))
        return cue
    }

    /// The Demo show emptied of its cues, with a 60 s and a 10 s sound, and `cues` in it; its window is up with
    /// the Active Cues tab shown.
    private func open(_ cues: [JSONValue]) async throws {
        let source = try XCTUnwrap(TestEngine.testShows?.appendingPathComponent("Demo"))
        let folder = engine.folder.appendingPathComponent("Scrub-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: source, to: folder)
        let file = folder.appendingPathComponent("Demo.openlab")
        var show = try XCTUnwrap(JSONValue.parse(String(contentsOf: file, encoding: .utf8)))
        var workspace = try XCTUnwrap(show["workspace"])
        var lists = try XCTUnwrap(workspace["cue_lists"]?.arrayValue)
        lists[0].set("cues", .array([]))
        workspace.set("cue_lists", .array(lists))
        show.set("workspace", workspace)
        try Data(show.text().utf8).write(to: file)
        try writeWAV(folder.appendingPathComponent("media/long.wav"), seconds: 60)
        try writeWAV(folder.appendingPathComponent("media/short.wav"), seconds: 10)
        let before = Set(app.windows.keys)
        await app.openWorkspace(url: file)
        await assertEventually("the window came") { self.app.windows.keys.contains { !before.contains($0) } }
        doc = try XCTUnwrap(app.windows.keys.first { !before.contains($0) })
        await assertEventually("the window shows the workspace") {
            self.store.model != nil && self.wc.cueList.listID != nil
        }
        for (index, cue) in cues.enumerated() {
            let sent = await store.send(command: .addCue(cue, list: Self.list, parent: nil, index: index))
            guard case .success = sent else { return XCTFail("add \(index): \(sent)") }
        }
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(x: 0, y: 0, width: 1200, height: 800), display: false)
        wc.setVisible(.sidebar, true)
        side.showTab(1)
        window.makeKeyAndOrderFront(nil)
        window.layoutIfNeeded()
        // As the app wires it, and the engine's answer kept for the test to wait on.
        let shown = store
        wc.onCueAction = { [unowned self] action in
            told.append(action)
            answer = app.run(action, on: shown)
        }
        try await play(0)
    }

    private func play(_ seconds: Double) async throws {
        try await engine.advance(seconds: seconds)
        _ = await store.client.send { .request(id: $0, .listPatchMappings) }
    }

    private func soon(
        _ message: String = "never became true", line: UInt = #line, _ condition: @MainActor () -> Bool
    ) async {
        let ok = await eventually {
            try? await self.play(0)
            return condition()
        }
        XCTAssertTrue(ok, message, line: line)
    }

    private func go(_ n: Int) async throws {
        guard case .success = await store.transport(.start(cue: Self.id(n))) else { return XCTFail("start \(n)") }
        try await play(0)
    }

    private func elapsed(_ n: Int) -> Double { store.progress[Self.id(n)]?.elapsed ?? -1 }

    /// Starts `n` and lets `seconds` of it play.
    private func run(_ n: Int, for seconds: Double) async throws {
        try await go(n)
        try await play(seconds)
        await soon("cue \(n) is \(seconds) s in") {
            self.elapsed(n) >= seconds - 0.2 && self.side.activeCues.contains(Self.id(n))
        }
    }

    // MARK: The row and the pointer

    private func cell(_ n: Int, line: UInt = #line) throws -> ActiveCueCell {
        let row = try XCTUnwrap(side.activeCues.firstIndex(of: Self.id(n)), "a row for cue \(n)", line: line)
        let cell = try XCTUnwrap(
            side.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell, line: line)
        wc.window?.layoutIfNeeded()
        cell.layoutSubtreeIfNeeded()
        return cell
    }

    /// The point `fraction` along `cell`'s row, in the window; past 0...1 is past the row's ends.
    private func point(_ cell: ActiveCueCell, _ fraction: Double) -> NSPoint {
        cell.convert(NSPoint(x: cell.bounds.width * fraction, y: cell.bounds.height / 2), to: nil)
    }

    private func mouse(_ type: NSEvent.EventType, at: NSPoint) throws -> NSEvent {
        let number = try XCTUnwrap(wc.window).windowNumber
        return try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: at, modifierFlags: [], timestamp: 0, windowNumber: number, context: nil,
                eventNumber: 0, clickCount: 1, pressure: 1))
    }

    /// The view the window's last press landed on: the drag and the release go to it, as AppKit gives them.
    private var pressed: NSView?
    private var pressedRow = NSRect.zero

    /// A mouse event given to the view the window finds at `at`. The test host's window is not the key one, so
    /// the window itself would take a press only to come forward.
    private func send(_ type: NSEvent.EventType, _ at: NSPoint) throws {
        let event = try mouse(type, at: at)
        switch type {
        case .leftMouseDown:
            let content = try XCTUnwrap(wc.window?.contentView)
            pressed = content.hitTest(content.superview?.convert(at, from: nil) ?? at)
            pressed?.mouseDown(with: event)
        case .leftMouseDragged: pressed?.mouseDragged(with: event)
        default: pressed?.mouseUp(with: event)
        }
    }

    private func move(over n: Int, at fraction: Double = 0.5) throws {
        let row = try cell(n)
        row.mouseMoved(with: try mouse(.mouseMoved, at: point(row, fraction)))
    }

    private func leave(_ n: Int) throws {
        let row = try cell(n)
        row.mouseExited(with: try mouse(.mouseMoved, at: NSPoint(x: -10, y: -10)))
    }

    /// Presses `n`'s row at `fraction` (not yet let go); where the press was.
    @discardableResult
    private func press(_ n: Int, at fraction: Double) throws -> ActiveCueCell {
        let row = try cell(n)
        pressedRow = row.convert(row.bounds, to: nil)
        try send(.leftMouseDown, point(row, fraction))
        return row
    }

    private func drag(_ row: ActiveCueCell, to fraction: Double) throws {
        try send(.leftMouseDragged, pressedPoint(fraction))
    }

    /// Lets go at `fraction`, waits for the engine to take what was told, and lets its next report come.
    private func release(_ row: ActiveCueCell, at fraction: Double) async throws {
        try send(.leftMouseUp, pressedPoint(fraction))
        if let result = await answer?.value {
            guard case .success = result else { return XCTFail("the engine refused: \(result)") }
        }
        answer = nil
        try await play(0.1)
    }

    /// `fraction` along the pressed row where it stood at the press: the pointer does not move with the row.
    private func pressedPoint(_ fraction: Double) -> NSPoint {
        NSPoint(x: pressedRow.minX + pressedRow.width * fraction, y: pressedRow.midY)
    }

    /// Takes hold of `n`'s row at `from`, drags to `to` and lets go.
    private func scrub(_ n: Int, to: Double, from: Double = 0.5) async throws {
        let row = try press(n, at: from)
        try drag(row, to: to)
        try await release(row, at: to)
    }

    /// Where the line of `n`'s row is drawn, as a part of the row; nil with no line.
    private func lineAt(_ n: Int) throws -> Double? {
        let row = try cell(n)
        if row.line.isHidden { return nil }
        XCTAssertEqual(row.line.frame.height, row.bounds.height, accuracy: 0.5, "as high as the row")
        XCTAssertEqual(row.line.frame.width, 3, accuracy: 0.1)
        XCTAssertGreaterThan(row.bounds.height, 40)
        return Double(row.line.frame.midX / row.bounds.width)
    }

    private func times(_ n: Int) throws -> String { try cell(n).times.stringValue }

    private func assertLeads(_ n: Int, _ word: String, line: UInt = #line) throws {
        let read = try times(n)
        XCTAssertTrue(read.hasPrefix(word), read, line: line)
    }

    private func counted(_ gone: Double, _ left: Double) -> String {
        SidebarViewController.timesText(elapsed: gone, remaining: left)
    }

    private func scrubs() -> [(Double, ScrubOf)] {
        told.compactMap { if case .scrub(_, let to, let of) = $0 { (to, of) } else { nil } }
    }

    // MARK: Flows

    func testFlow1ALineStandsAtTheProgressWhileThePointerIsOverTheRow() async throws {
        try await open([Self.cue(1, "Rain", Self.audio())])
        try await run(1, for: 15)
        XCTAssertNil(try lineAt(1), "no line at rest")
        try move(over: 1, at: 0.8)
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 0.25, accuracy: 0.01, "at the progress, not at the pointer")
        let row = try cell(1)
        XCTAssertEqual(
            row.bar.frame.width * CGFloat(row.bar.doubleValue), row.line.frame.midX, accuracy: 2,
            "at the end of the bar")
        XCTAssertTrue(
            row.trackingAreas.contains { $0.options.contains([.mouseMoved, .mouseEnteredAndExited]) },
            "the row hears the pointer")
        try await play(15)
        await soon("the line follows the progress") { self.elapsed(1) >= 29.8 }
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 0.5, accuracy: 0.01)
        try leave(1)
        XCTAssertNil(try lineAt(1), "gone when the pointer leaves")
        XCTAssertEqual(told, [])
    }

    func testFlow2APressDragAndReleaseMovesTheCueOnceOnLettingGo() async throws {
        try await open([Self.cue(1, "Rain", Self.audio())])
        try await run(1, for: 10)
        let row = try press(1, at: 0.5)
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 0.5, accuracy: 0.01, "takes hold at the press")
        XCTAssertEqual(try times(1), counted(30, 30))
        XCTAssertEqual(row.bar.doubleValue, 0.5, accuracy: 0.001)
        try drag(row, to: 0.75)
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 0.75, accuracy: 0.01, "one to one")
        XCTAssertEqual(try times(1), counted(45, 15))
        try await play(5)
        await soon("the sound plays on unmoved") { self.elapsed(1) >= 14.8 }
        XCTAssertLessThan(elapsed(1), 16)
        XCTAssertEqual(try times(1), counted(45, 15), "the row still reads the hold")
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 0.75, accuracy: 0.01)
        XCTAssertEqual(told, [], "nothing is told during the drag")
        try await release(row, at: 0.75)
        await soon("the sound goes on from there") { abs(self.elapsed(1) - 45) < 0.3 }
        XCTAssertEqual(scrubs().map(\.1), [.action])
        XCTAssertEqual(try XCTUnwrap(scrubs().first).0, 45, accuracy: 0.3)
        XCTAssertEqual(store.cueStates[Self.id(1)]?.state, .running)
        // A click with no drag moves the cue to that point.
        let again = try press(1, at: 0.25)
        try await release(again, at: 0.25)
        await soon { abs(self.elapsed(1) - 15) < 0.3 }
        XCTAssertEqual(scrubs().count, 2)
        // A press anywhere off the buttons is the row's, the words included.
        let words = again.convert(NSPoint(x: again.title.bounds.midX, y: again.title.bounds.midY), from: again.title)
        XCTAssertTrue(wc.window?.contentView?.hitTest(again.convert(words, to: nil)) is ActiveCueScrollView)
    }

    func testFlow3APausedCueStaysPausedAtTheNewPointAndResumesThere() async throws {
        try await open([Self.cue(1, "Rain", Self.audio())])
        try await run(1, for: 10)
        _ = await store.transport(.pause(cue: Self.id(1)))
        await soon { self.store.cueStates[Self.id(1)]?.state == .paused }
        try await scrub(1, to: 0.75)
        await soon("moved") { abs(self.elapsed(1) - 45) < 0.3 }
        try await play(3)
        XCTAssertEqual(store.cueStates[Self.id(1)]?.state, .paused)
        XCTAssertEqual(elapsed(1), 45, accuracy: 0.3, "it stays there")
        try assertLeads(1, loc("cue.state.paused"))
        _ = await store.transport(.resume(cue: Self.id(1)))
        try await play(2)
        await soon("resumes from there") { abs(self.elapsed(1) - 47) < 0.4 }
    }

    func testFlow4EndsFollowsAndContinuesComeByThemselves() async throws {
        try await open([
            Self.cue(1, "Lead", Self.audio(), continueMode: "auto_follow"),
            Self.cue(2, "Follower", Self.audio()),
            Self.cue(3, "Continuer", Self.audio(), continueMode: "auto_continue"),
            Self.cue(4, "Continued", Self.audio()),
        ])
        try await run(1, for: 2)
        let row = try press(1, at: 0.5)
        try drag(row, to: 1.5)
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 1, accuracy: 0.01, "no further than the end")
        XCTAssertEqual(try times(1), counted(60, 0))
        try await play(2)
        XCTAssertEqual(store.cueStates[Self.id(1)]?.state, .running, "nothing ends while held")
        XCTAssertNotEqual(store.cueStates[Self.id(2)]?.state, .running)
        try await release(row, at: 1.5)
        try await play(0.2)
        await soon("it ends and the follow comes") {
            !self.side.activeCues.contains(Self.id(1)) && self.store.cueStates[Self.id(2)]?.state == .running
        }
        _ = await store.transport(.hardStopAll)
        await soon { self.side.activeCues.isEmpty }
        // Paused: the end and the follow come on resume.
        try await run(1, for: 2)
        _ = await store.transport(.pause(cue: Self.id(1)))
        await soon { self.store.cueStates[Self.id(1)]?.state == .paused }
        try await scrub(1, to: 2)
        try await play(2)
        XCTAssertEqual(store.cueStates[Self.id(1)]?.state, .paused)
        XCTAssertNotEqual(store.cueStates[Self.id(2)]?.state, .running)
        _ = await store.transport(.resume(cue: Self.id(1)))
        try await play(0.2)
        await soon("the follow comes on resume") { self.store.cueStates[Self.id(2)]?.state == .running }
        // Before the start is the start.
        _ = await store.transport(.hardStopAll)
        try await run(1, for: 5)
        try await scrub(1, to: -0.5)
        XCTAssertEqual(try XCTUnwrap(scrubs().last).0, 0)
        await soon { self.elapsed(1) < 0.5 }
        // An auto-continue that fired is left as it is.
        _ = await store.transport(.hardStopAll)
        try await run(3, for: 5)
        await soon { self.store.cueStates[Self.id(4)]?.state == .running }
        try await scrub(3, to: 0)
        await soon { self.elapsed(3) < 0.5 }
        XCTAssertEqual(store.cueStates[Self.id(4)]?.state, .running)
        XCTAssertGreaterThan(elapsed(4), 4, "the continued cue plays on")
    }

    func testFlow5ALoopsRowIsThePassSlicesTheWholeAndARateItsHalf() async throws {
        let slices: JSONValue = .array([.object(["time": .double(5), "play_count": .int(3)])])
        try await open([
            Self.cue(1, "Loop", Self.audio("media/short.wav", ["last_slice_play_count": .int(0)])),
            Self.cue(2, "Slices", Self.audio("media/short.wav", ["slices": slices])),
            Self.cue(3, "Fast", Self.audio("media/long.wav", ["rate": .double(2)])),
        ])
        try await go(1)
        try await play(23)
        await soon { self.elapsed(1) >= 22.8 && self.store.mediaDurations[Self.id(1)]?.file != nil }
        let row = try press(1, at: 0.8)
        XCTAssertEqual(try times(1), counted(28, 2), "two passes gone, 8 s into the third")
        try await release(row, at: 0.8)
        XCTAssertEqual(scrubs().map(\.1), [.pass])
        XCTAssertEqual(try XCTUnwrap(scrubs().first).0, 8, accuracy: 0.05)
        try await play(0.5)
        await soon("moved inside the pass") {
            self.elapsed(1) > 20 && abs(self.elapsed(1).truncatingRemainder(dividingBy: 10) - 8.5) < 0.4
        }
        try await play(4)
        await soon("the loop goes on") { self.elapsed(1) > 30 }
        XCTAssertEqual(store.cueStates[Self.id(1)]?.state, .running)
        _ = await store.transport(.hardStopAll)
        await soon { self.side.activeCues.isEmpty }
        // Slices played three times: 5 + 3 * 5 = 20 s.
        try await run(2, for: 2)
        try await scrub(2, to: 0.5)
        XCTAssertEqual(try XCTUnwrap(scrubs().last).1, .action)
        XCTAssertEqual(try XCTUnwrap(scrubs().last).0, 10, accuracy: 0.05)
        await soon { abs(self.elapsed(2) - 10) < 0.3 }
        _ = await store.transport(.hardStopAll)
        await soon { self.side.activeCues.isEmpty }
        // At twice the rate the 60 s file takes 30 s.
        try await run(3, for: 2)
        try await scrub(3, to: 0.5)
        XCTAssertEqual(try XCTUnwrap(scrubs().last).0, 15, accuracy: 0.05)
        await soon { abs(self.elapsed(3) - 15) < 0.3 }
    }

    func testFlow6WaitsFadesAndPostWaitsMoveToo() async throws {
        let wait: JSONValue = .object(["type": .string("wait"), "duration": .double(20)])
        let fade: JSONValue = .object([
            "type": .string("fade"), "target": .string(Self.id(3).raw), "duration": .double(20),
            "curve": FadeCurveSpec().json,
            "levels": .object(["master_db": .double(-40), "output_db": .array([]), "crosspoints": .array([])]),
            "stop_target_when_done": .bool(false), "mode": .string("absolute"),
        ])
        try await open([
            Self.cue(1, "Hold", wait, continueMode: "auto_follow"),
            Self.cue(2, "Down", fade),
            Self.cue(3, "Bed", Self.audio()),
            Self.cue(4, "Tail", Self.audio("media/short.wav"), postWait: 30, continueMode: "auto_continue"),
            Self.cue(5, "Next", Self.audio()),
        ])
        try await run(1, for: 2)
        try await scrub(1, to: 0.9)
        await soon { abs(self.elapsed(1) - 18) < 0.3 }
        try await play(2.5)
        await soon("the follow comes at the moved end") { self.store.cueStates[Self.id(2)]?.state.isActive == true }
        _ = await store.transport(.hardStopAll)
        await soon { self.side.activeCues.isEmpty }
        try await go(3)
        try await run(2, for: 2)
        try await scrub(2, to: 0.75)
        await soon { abs(self.elapsed(2) - 15) < 0.3 }
        try await play(5.5)
        await soon("the Fade arrives on time") { !self.side.activeCues.contains(Self.id(2)) }
        _ = await store.transport(.hardStopAll)
        await soon { self.side.activeCues.isEmpty }
        // A cue whose sound is over counts its post-wait, and moves in that.
        try await go(4)
        try await play(12)
        await soon { self.store.cueStates[Self.id(4)]?.state == .postWaiting }
        try move(over: 4)
        XCTAssertEqual(try XCTUnwrap(lineAt(4)), 12.0 / 30, accuracy: 0.03)
        try await scrub(4, to: 0.9)
        XCTAssertEqual(try XCTUnwrap(scrubs().last).1, .postWait)
        XCTAssertEqual(try XCTUnwrap(scrubs().last).0, 27, accuracy: 0.1)
        try await play(3.5)
        await soon("the continue comes at the moved end") {
            self.store.cueStates[Self.id(5)]?.state == .running
        }
    }

    func testFlow7ATimelineAndAPlaylistRowMoveTheirChildren() async throws {
        let playlist: JSONValue = .object([
            "type": .string("group"),
            "mode": .object(["type": .string("playlist"), "loop": .bool(false), "shuffle": .bool(false)]),
            "children": .array([
                Self.cue(6, "One", Self.audio("media/short.wav")), Self.cue(7, "Two", Self.audio("media/short.wav")),
            ]),
        ])
        try await open([
            Self.cue(
                1, "Scene",
                TestSnapshots.groupKind([
                    Self.cue(2, "Early", Self.audio("media/short.wav")), Self.cue(3, "Long", Self.audio()),
                    Self.cue(4, "Late", Self.audio("media/short.wav"), preWait: 40),
                ])),
            Self.cue(5, "Music", playlist),
        ])
        try await go(1)
        try await play(2)
        await soon {
            self.store.progress[Self.id(1)]?.remaining != nil && self.side.activeCues.contains(Self.id(3))
        }
        // 60 s in all: to 30 s.
        try await scrub(1, to: 0.5)
        await soon("the children are where they would be") {
            abs(self.elapsed(3) - 30) < 0.4 && !self.side.activeCues.contains(Self.id(2))
        }
        XCTAssertNotEqual(store.cueStates[Self.id(4)]?.state, .running, "not started yet")
        try await scrub(1, to: 45.0 / 60)
        await soon("started") { abs(self.elapsed(4) - 5) < 0.4 }
        XCTAssertEqual(elapsed(3), 45, accuracy: 0.4)
        _ = await store.transport(.hardStopAll)
        await soon { self.side.activeCues.isEmpty }
        try await go(5)
        try await play(2)
        await soon { self.store.progress[Self.id(5)]?.remaining != nil && self.elapsed(6) > 1.5 }
        try await scrub(5, to: 0.75)
        await soon("the second child plays at its 5 s") {
            abs(self.elapsed(7) - 5) < 0.4 && !self.side.activeCues.contains(Self.id(6))
        }
    }

    func testFlow8ACueThatEndsWhileHeldEndsTheDragAndNoOtherRowIsTaken() async throws {
        try await open([
            Self.cue(1, "Short", Self.audio("media/short.wav"), continueMode: "auto_follow"),
            Self.cue(2, "Other", Self.audio()), Self.cue(3, "Third", Self.audio()),
        ])
        try await go(1)
        try await go(3)
        try await play(2)
        await soon { self.side.activeCues == [Self.id(1), Self.id(3)] && self.elapsed(1) > 1.5 }
        let row = try press(1, at: 0.5)
        try drag(row, to: 0.2)
        try await play(9)
        await soon("it ends and follows as always") {
            !self.side.activeCues.contains(Self.id(1)) && self.store.cueStates[Self.id(2)]?.state == .running
        }
        XCTAssertNil(side.scrubHold, "the drag is over")
        for n in [2, 3] {
            XCTAssertTrue(try cell(n).line.isHidden, "no other row is taken hold of")
        }
        let before = elapsed(3)
        try drag(row, to: 0.9)
        try await release(row, at: 0.9)
        try await play(1)
        await soon { self.elapsed(3) > before + 0.5 }
        XCTAssertEqual(told, [], "letting go changes nothing")
        XCTAssertLessThan(elapsed(3), before + 2)
        XCTAssertTrue(try cell(3).line.isHidden)
    }

    /// The row that is held keeps its hold while the rows are redrawn and reused under the pointer, and
    /// what is told on release is the cue that was pressed.
    func testAHeldRowThatMovesAndIsRebuiltStillTellsItsOwnCue() async throws {
        try await open([Self.cue(1, "First", Self.audio()), Self.cue(2, "Second", Self.audio())])
        try await run(1, for: 2)
        try await run(2, for: 2)
        XCTAssertEqual(side.activeCues, [Self.id(1), Self.id(2)])
        let row = try press(1, at: 0.5)
        _ = await store.send(command: .setSwitch(.activeCuesNewestTop, true))
        await soon("the rows turned over") { self.side.activeCues.first == Self.id(2) }
        try drag(row, to: 0.25)
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 0.25, accuracy: 0.01, "its own row, where it stands now")
        XCTAssertTrue(try cell(2).line.isHidden)
        try await release(row, at: 0.25)
        XCTAssertEqual(told, [.scrub(cue: Self.id(1), to: 15, of: .action)])
        await soon { abs(self.elapsed(1) - 15) < 0.3 }
        XCTAssertLessThan(elapsed(2), 10)
    }

    /// Let go off the row, over another row or none, the line goes with the pointer; let go on it, it stays.
    func testAfterAReleaseTheLineStandsOnlyWhereThePointerIs() async throws {
        try await open([Self.cue(1, "First", Self.audio()), Self.cue(2, "Second", Self.audio())])
        try await run(1, for: 2)
        try await run(2, for: 2)
        try move(over: 1)
        var row = try press(1, at: 0.5)
        try await release(row, at: 0.25)
        XCTAssertNotNil(try lineAt(1), "let go on the row")
        // Past the row's end, and out of the sidebar.
        row = try press(1, at: 0.5)
        try drag(row, to: -0.5)
        try await release(row, at: -0.5)
        XCTAssertNil(try lineAt(1), "let go off the row")
        XCTAssertNil(try lineAt(2))
        // Over the other row.
        row = try press(1, at: 0.5)
        let other = try cell(2)
        let there = other.convert(NSPoint(x: other.bounds.midX, y: other.bounds.midY), to: nil)
        try send(.leftMouseDragged, there)
        try send(.leftMouseUp, there)
        _ = await answer?.value
        XCTAssertNil(try lineAt(1), "the held row's line goes")
        XCTAssertNotNil(try lineAt(2), "the pointer is over this one")
    }

    /// AppKit may tell of rows entered and left while a button is held, as rows are rebuilt under it; and
    /// it gives a press's drag and release only to a view that stayed in its window.
    func testAHeldRowIsNotEndedOrMovedByRowsEnteredOrRebuilt() async throws {
        try await open([Self.cue(1, "First", Self.audio()), Self.cue(2, "Second", Self.audio())])
        try await run(1, for: 2)
        try await run(2, for: 2)
        let row = try press(1, at: 0.5)
        XCTAssertTrue(pressed is ActiveCueScrollView, "a view no reload takes out of the window")
        try drag(row, to: 0.25)
        let other = try cell(2)
        other.mouseEntered(with: try mouse(.mouseMoved, at: point(other, 0.8)))
        other.mouseExited(with: try mouse(.mouseMoved, at: point(other, 0.8)))
        XCTAssertEqual(side.scrubHold?.cue, Self.id(1))
        XCTAssertTrue(try cell(2).line.isHidden, "no line on a row passed over")
        side.activeTable.reloadData()
        XCTAssertEqual(try XCTUnwrap(lineAt(1)), 0.25, accuracy: 0.01)
        try await release(row, at: 0.25)
        XCTAssertEqual(told, [.scrub(cue: Self.id(1), to: 15, of: .action)])
    }

    /// At the narrowest sidebar a held row drops its state word and keeps both times.
    func testAHeldRowTooNarrowForItsWordKeepsBothTimes() async throws {
        try await open([Self.cue(1, "Rain", Self.audio())])
        try await run(1, for: 10)
        _ = await store.transport(.pause(cue: Self.id(1)))
        await soon { self.store.cueStates[Self.id(1)]?.state == .paused }
        wc.sidebarWidthConstraint?.constant = SidebarViewController.minWidth
        try await play(0.1)
        let word = CueStateStyle.style(for: .paused).label
        let rest = try times(1)
        XCTAssertTrue(rest.hasPrefix(word), "at rest the word stays: \(rest)")
        let row = try press(1, at: 0.75)
        XCTAssertEqual(try times(1), counted(45, 15))
        let field = try cell(1).times
        XCTAssertLessThanOrEqual(
            (field.stringValue as NSString).size(withAttributes: [.font: try XCTUnwrap(field.font)]).width + 4,
            field.frame.width, "whole")
        try await release(row, at: 0.75)
        let after = try times(1)
        XCTAssertTrue(after.hasPrefix(word), "the word is back: \(after)")
    }

    func testFlow9RowsWithNoLengthShowNoLineAndTheButtonsAndEscWorkAsBefore() async throws {
        let still: JSONValue = .object([
            "type": .string("group"), "mode": .object(["type": .string("start_first_and_enter")]),
            "children": .array([Self.cue(6, "Child", Self.audio())]),
        ])
        try await open([
            Self.cue(1, "Waiting", Self.audio(), preWait: 30), Self.cue(2, "Rain", Self.audio()),
            Self.cue(3, "First only", still),
        ])
        try await go(1)
        await soon { self.side.activeCues.contains(Self.id(1)) }
        try move(over: 1)
        XCTAssertNil(try lineAt(1), "no line in a pre-wait")
        let waiting = try press(1, at: 0.5)
        try await release(waiting, at: 0.5)
        try await play(1)
        XCTAssertEqual(store.cueStates[Self.id(1)]?.state, .preWaiting, "the press did nothing")
        try await go(3)
        await soon { self.side.activeCues.contains(Self.id(3)) }
        try move(over: 3)
        XCTAssertNil(try lineAt(3), "a group that has no time to move to")
        try await run(2, for: 2)
        try move(over: 2)
        XCTAssertNotNil(try lineAt(2))
        // The buttons are the row's, not the line's.
        let rain = try cell(2)
        rain.pauseButton.performClick(nil)
        await soon { self.store.cueStates[Self.id(2)]?.state == .paused }
        try cell(2).pauseButton.performClick(nil)
        await soon { self.store.cueStates[Self.id(2)]?.state == .running }
        let mid = rain.pauseButton.convert(
            NSPoint(x: rain.pauseButton.bounds.midX, y: rain.pauseButton.bounds.midY), to: nil)
        XCTAssertTrue(wc.window?.contentView?.hitTest(mid) === rain.pauseButton)
        XCTAssertEqual(scrubs().count, 0)
        // Esc during a drag panics and ends the drag.
        let held = try press(2, at: 0.6)
        let esc = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: "\u{1B}", charactersIgnoringModifiers: "\u{1B}", isARepeat: false, keyCode: 53))
        _ = app.handleKeyDown(esc)
        XCTAssertNil(side.scrubHold)
        await soon { self.store.cueStates[Self.id(2)]?.state != .running }
        try await release(held, at: 0.9)
        try await play(1)
        await soon("the panic ends the cue") { !self.side.activeCues.contains(Self.id(2)) }
        XCTAssertEqual(scrubs().count, 0)
        try await run(2, for: 2)
        try cell(2).panicButton.performClick(nil)
        await soon { self.store.cueStates[Self.id(2)]?.state != .running }
    }

    func testFlow10APreviewedAndAnAuditionedCueSayTheyAreAndMoveAlone() async throws {
        try await open([Self.cue(1, "Rain", Self.audio()), Self.cue(2, "Wind", Self.audio())])
        try await run(2, for: 2)
        guard case .success = await store.transport(.preview(cue: Self.id(1))) else { return XCTFail("preview") }
        try await play(5)
        await soon("the preview has a row") {
            self.side.activeCues.contains(Self.id(1)) && self.store.previews[Self.id(1)] != nil
        }
        try assertLeads(1, loc("cue.previewing"))
        XCTAssertFalse(try cell(1).pauseButton.isEnabled)
        // At the narrowest sidebar the word stays and the time left is whole.
        wc.sidebarWidthConstraint?.constant = SidebarViewController.minWidth
        try await play(0.1)
        let narrow = try cell(1).times
        let read = narrow.stringValue
        XCTAssertTrue(read.hasPrefix(loc("cue.previewing")) && read.contains("-00:"), read)
        XCTAssertLessThanOrEqual(
            (read as NSString).size(withAttributes: [.font: try XCTUnwrap(narrow.font)]).width + 4,
            narrow.frame.width, read)
        XCTAssertFalse(read.contains(CueTime.running(store.previews[Self.id(1)]?.elapsed ?? 0)), read)
        wc.sidebarWidthConstraint?.constant = 280
        try await scrub(1, to: 0.5)
        await soon("the preview moved") { abs((self.store.previews[Self.id(1)]?.elapsed ?? 0) - 30) < 0.4 }
        XCTAssertNotEqual(store.cueStates[Self.id(1)]?.state, .running, "the cue of the show is not started")
        XCTAssertLessThan(elapsed(2), 10)
        try cell(1).panicButton.performClick(nil)
        try await play(2)
        await soon("the panic button ends the preview") { !self.side.activeCues.contains(Self.id(1)) }
        guard case .success = await store.transport(.preview(cue: Self.id(1), audition: true)) else {
            return XCTFail("audition")
        }
        try await play(2)
        await soon { self.side.activeCues.contains(Self.id(1)) && self.store.previews[Self.id(1)] != nil }
        try assertLeads(1, loc("cue.auditioning"))
        try await scrub(1, to: 0.5)
        await soon { abs((self.store.previews[Self.id(1)]?.elapsed ?? 0) - 30) < 0.4 }
    }

    func testAPressOnARowsDisabledButtonTakesNoHold() async throws {
        try await open([Self.cue(1, "Rain", Self.audio())])
        guard case .success = await store.transport(.preview(cue: Self.id(1))) else { return XCTFail("preview") }
        try await play(5)
        await soon("the preview has a row that can be moved") {
            self.side.activeCues == [Self.id(1)] && self.side.scrubSpan(Self.id(1)) != nil
        }
        let button = try cell(1).pauseButton
        XCTAssertFalse(button.isEnabled)
        let at = button.convert(NSPoint(x: button.bounds.midX, y: button.bounds.midY), to: nil)
        try send(.leftMouseDown, at)
        XCTAssertNil(side.scrubHold, "a press on a button is not a press on the row")
        try send(.leftMouseUp, at)
        XCTAssertNil(side.scrubHold)
        XCTAssertNil(try cell(1).lineFraction, "and no line is left at the pressed place")
        XCTAssertEqual(told, [])
    }

    func testFlow11ItWorksInShowModeAndIsNoEdit() async throws {
        try await open([Self.cue(1, "Rain", Self.audio())])
        let before = (store.revision, store.document?.dirty, store.document?.canUndo, store.document?.undoName)
        _ = await store.setShowMode(true).value
        await soon { self.wc.isShowMode }
        try await run(1, for: 2)
        try await scrub(1, to: 0.5)
        await soon("it moved") { abs(self.elapsed(1) - 30) < 0.3 }
        XCTAssertEqual(store.revision, before.0, "no edit")
        XCTAssertEqual(store.document?.dirty, before.1)
        XCTAssertEqual(store.document?.canUndo, before.2)
        XCTAssertEqual(store.document?.undoName, before.3)
    }

    /// Closing the window while a row is held tells nothing.
    func testAWindowClosedWhileARowIsHeldTellsNothing() async throws {
        try await open([Self.cue(1, "Rain", Self.audio())])
        try await run(1, for: 2)
        let row = try press(1, at: 0.5)
        let sidebar = side
        let window = try XCTUnwrap(wc.window)
        window.close()
        XCTAssertNil(sidebar.scrubHold)
        window.sendEvent(
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: .leftMouseUp, location: row.convert(NSPoint(x: 10, y: 10), to: nil), modifierFlags: [],
                    timestamp: 0, windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                    pressure: 0)))
        XCTAssertEqual(told, [])
    }
}

extension WorkspaceWindowController {
    /// `cue`'s row of Active Cues, the sidebar shown on that tab.
    func activeRow(_ cue: ModelID) throws -> ActiveCueCell {
        setVisible(.sidebar, true)
        sidebar.showTab(1)
        window?.layoutIfNeeded()
        let row = try XCTUnwrap(sidebar.activeCues.firstIndex(of: cue), "an Active Cues row")
        let cell = try XCTUnwrap(
            sidebar.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell)
        cell.layoutSubtreeIfNeeded()
        return cell
    }
}

extension ActiveCueCell {
    /// A click at `fraction` along the row, the release going to the view that has it in the app.
    func click(at fraction: Double) throws {
        mouseDown(with: try mouse(.leftMouseDown, at: fraction))
        enclosingScrollView?.mouseUp(with: try mouse(.leftMouseUp, at: fraction))
    }

    /// A mouse event at `fraction` along the row, as the window would give it.
    func mouse(_ type: NSEvent.EventType, at fraction: Double) throws -> NSEvent {
        let point = convert(NSPoint(x: bounds.width * fraction, y: bounds.height / 2), to: nil)
        return try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: point, modifierFlags: [], timestamp: 0,
                windowNumber: window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
    }
}
