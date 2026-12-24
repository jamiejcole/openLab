// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The Toolbox (QLab 5 manual p. 98): the cue types as a list beside the cue list, on the real engine. Each
/// flow names the operator's action and what the window then shows; a drag is the drop logic of the
/// two lists (the press and drag with a real mouse are AppKit's).
@MainActor
final class ToolboxTests: XCTestCase {
    var app: AppController!
    var engine: TestEngine!
    var doc: ModelID = "none"
    var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    var store: WorkspaceStore { wc.store }
    var list: ModelID { shownList(of: wc) }
    var delegate: AppDelegate!

    override func setUp() async throws {
        engine = try await TestEngine.start()
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        app = AppController(session: session, scheduler: ManualScheduler())
        app.keyWindow = { [unowned self] in app.windows[doc]?.window }
        app.isTextEditing = { false }
        app.beep = {}
        delegate = AppDelegate()
        delegate.appController = app
        session.start()
        await assertEventually { session.appClient.state == .connected }
        guard case .success(let new) = await session.newWorkspace() else { return XCTFail("new") }
        doc = new
        await assertEventually {
            self.app.windows[new]?.store.model != nil && self.app.windows[new]?.cueList.listID != nil
        }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1300, height: 860), display: false)
        wc.window?.layoutIfNeeded()
    }

    override func tearDown() async throws {
        delegate = nil
        app?.closeAllWindows()
        app = nil
        engine?.stopInBackground()
    }

    // MARK: Doing what the operator does

    private func sync() async { _ = await store.client.send({ .request(id: $0, .listPatchMappings) }) }

    private func settle() {
        wc.window?.layoutIfNeeded()
        wc.window?.displayIfNeeded()
        wc.window?.layoutIfNeeded()
    }

    private var menuItems: [NSMenuItem] {
        func all(_ items: [NSMenuItem]) -> [NSMenuItem] {
            items + items.compactMap(\.submenu).flatMap { all($0.items) }
        }
        return all(menus.bar.items.compactMap(\.submenu).flatMap(\.items))
    }
    private lazy var menus = MainMenu.make()

    /// The View menu's Toolbox item.
    private func viewItem() throws -> NSMenuItem {
        try XCTUnwrap(menuItems.first { $0.title == loc("menu.view.toolbox") })
    }

    /// The Cues menu as it is when opened: the delegate arranges it for the front workspace.
    private func openCuesMenu() -> NSMenu {
        delegate.menuNeedsUpdate(menus.cues)
        return menus.cues
    }

    private func cuesMenuKinds() -> [String] {
        openCuesMenu().items.compactMap { $0.representedObject as? String }
    }

    private func row(of kind: NewCueKind) throws -> Int {
        try XCTUnwrap(wc.toolbox.kinds.firstIndex(of: kind))
    }

    private func cell(_ row: Int) throws -> ToolboxCell {
        try XCTUnwrap(wc.toolbox.table.view(atColumn: 0, row: row, makeIfNecessary: true) as? ToolboxCell)
    }

    /// A double-click on the row: the table's own action, with the row picked.
    private func doubleClick(_ kind: NewCueKind) throws {
        let table = wc.toolbox.table
        table.selectRowIndexes(IndexSet(integer: try row(of: kind)), byExtendingSelection: false)
        XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(table.doubleAction), to: table.target, from: table))
    }

    /// A drag of `kind`'s row to above `target` in the Toolbox, as the table is asked about it.
    private func dragRow(_ kind: NewCueKind, above target: Int) throws {
        let drag = ToolbarDrag(try XCTUnwrap(wc.toolbox.dragItem(row: try row(of: kind))))
        let table = wc.toolbox.table
        XCTAssertEqual(
            wc.toolbox.tableView(table, validateDrop: drag, proposedRow: target, proposedDropOperation: .on), .move)
        XCTAssertTrue(
            wc.toolbox.tableView(table, acceptDrop: drag, row: target, dropOperation: .above), "the move was taken")
    }

    private func addMemos(_ count: Int) async -> [ModelID] {
        var ids: [ModelID] = []
        for _ in 0..<count {
            if let id = await wc.editor.add(.memo, after: ids.last.map { [$0] } ?? []) { ids.append(id) }
        }
        await assertEventually("the cues are listed") { self.wc.cueList.roots.count == count }
        return ids
    }

    // MARK: Flows

    /// Toolbox closed; Cmd-K (View > Toolbox), the footer button or the View item opens a list of every
    /// cue type at the left of the cue list, each row with its icon, name and its Cmd-number key for the
    /// first rows; the cue-type toolbar stays above; again closes it, and the footer button and the View
    /// item show the state.
    func testTheToolboxOpensFromTheKeyTheFooterAndTheViewMenuAndListsEveryCueType() throws {
        let item = try viewItem()
        XCTAssertEqual(item.keyEquivalent, "k")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command])
        let button = try XCTUnwrap(wc.footer.toggles[.toolbox])
        XCTAssertTrue(wc.toolbox.isHidden, "closed to begin with")
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .off)
        XCTAssertEqual(button.state, .off)
        XCTAssertEqual(button.contentTintColor, .secondaryLabelColor, "closed: its picture is not tinted")
        XCTAssertEqual(try accentPixels(button), 0, "closed: no accent colour drawn")

        // The menu item (the key is its equivalent) opens it.
        delegate.toggleLayoutArea(item)
        settle()
        XCTAssertFalse(wc.toolbox.isHidden)
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .on, "the View item shows it is open")
        XCTAssertEqual(button.state, .on, "and so does the footer button")
        XCTAssertEqual(button.contentTintColor, .controlAccentColor, "open: its picture is tinted")
        XCTAssertGreaterThan(try accentPixels(button), 10, "open: the picture is drawn in the accent colour")

        // Every cue type is a row, in the Cues menu's order, with its icon and name, and the first rows
        // with their keys (QLab's: Group 0, Audio 1, Mic 2, Video 3, Text 5, Fade 7, Network 8, MIDI 9).
        let table = wc.toolbox.table
        XCTAssertEqual(table.numberOfRows, NewCueKind.allCases.count)
        XCTAssertEqual(Set(wc.toolbox.kinds), Set(NewCueKind.allCases))
        XCTAssertEqual(Array(wc.toolbox.kinds.prefix(4)), [.group, .audio, .mic, .video])
        let keys = ["0", "1", "2", "3", "5", "7", "8", "9"]
        for (i, kind) in wc.toolbox.kinds.enumerated() {
            let row = try cell(i)
            XCTAssertEqual(row.name.stringValue, loc(kind.titleKey))
            XCTAssertEqual(row.key.stringValue, keys.indices.contains(i) ? "\u{2318}\(keys[i])" : "", "row \(i)")
            XCTAssertEqual(
                IconLookup.drawingName(of: row.iconView.image), CueToolbarView.icon(for: kind)?.drawing,
                "\(kind) shows the toolbar's drawing")
        }

        // It stands at the left of the cue list, under the toolbar, which stays.
        XCTAssertFalse(wc.cueToolbar.isHidden)
        let toolbox = wc.toolbox.convert(wc.toolbox.bounds, to: nil)
        let toolbar = wc.cueToolbar.convert(wc.cueToolbar.bounds, to: nil)
        let cues = wc.cueList.view.convert(wc.cueList.view.bounds, to: nil)
        XCTAssertLessThanOrEqual(toolbox.maxX, cues.minX + 1, "left of the list")
        XCTAssertGreaterThanOrEqual(toolbar.minY, toolbox.maxY - 1, "under the toolbar")
        XCTAssertEqual(toolbox.width, ToolboxView.width, accuracy: 1)

        // The footer button closes it, and the key's item opens it again.
        button.performClick(nil)
        settle()
        XCTAssertTrue(wc.toolbox.isHidden)
        XCTAssertEqual(button.contentTintColor, .secondaryLabelColor, "closed by its own click: not tinted")
        for area in [LayoutArea.masthead, .inspector, .sidebar] {
            let neighbour = try XCTUnwrap(wc.footer.toggles[area])
            XCTAssertEqual(
                neighbour.contentTintColor, neighbour.state == .on ? .controlAccentColor : .secondaryLabelColor,
                "\(area) is tinted by its state as the toolbox button is")
        }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .off, "the View item follows the footer button")
        button.performClick(nil)
        XCTAssertFalse(wc.toolbox.isHidden)
        delegate.toggleLayoutArea(item)
        XCTAssertTrue(wc.toolbox.isHidden, "the same key closes it")
        XCTAssertEqual(button.state, .off)
    }

    /// How many of the pixels `button` draws are bluish, as the accent colour is (read from its own drawing).
    private func accentPixels(_ button: NSButton) throws -> Int {
        button.layoutSubtreeIfNeeded()
        let rep = try XCTUnwrap(button.bitmapImageRepForCachingDisplay(in: button.bounds))
        button.cacheDisplay(in: button.bounds, to: rep)
        var count = 0
        for x in 0..<rep.pixelsWide {
            for y in 0..<rep.pixelsHigh {
                guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), c.alphaComponent > 0.3 else { continue }
                if c.blueComponent > c.redComponent + 0.25 && c.blueComponent > c.greenComponent + 0.1 { count += 1 }
            }
        }
        return count
    }

    /// Toolbox open, a cue selected; a double-click on Audio adds an Audio cue as the toolbar does (after
    /// the selection, selected, undoable); a drag onto the list lands it at the drop position.
    func testADoubleClickOrADragOfTheAudioRowAddsAnAudioCueWhereTheToolbarWould() async throws {
        let memos = await addMemos(3)
        wc.setVisible(.toolbox, true)
        wc.cueList.selectAsUser([memos[0]])
        settle()

        try doubleClick(.audio)
        await assertEventually("an Audio cue after the selected one, selected") {
            self.wc.cueList.roots.count == 4 && self.wc.cueList.roots[1].cue.kindType == "audio"
                && self.wc.cueList.selectedIDs() == [self.wc.cueList.roots[1].id]
        }
        XCTAssertEqual(wc.cueList.roots.map(\.id).filter { memos.contains($0) }, memos, "the others stay")
        // The same cue the toolbar's button makes (Audio is its second group's first button).
        let fromToolbox = try XCTUnwrap(store.model?.cue(wc.cueList.roots[1].id))
        wc.cueList.selectAsUser([memos[2]])
        let audioGroup = try XCTUnwrap(CueToolbarView.kinds.firstIndex { $0 == [.audio, .mic] })
        wc.cueToolbar.add(group: audioGroup, segment: 0)
        await assertEventually("the toolbar's Audio cue after the third memo") {
            self.wc.cueList.roots.count == 5 && self.wc.cueList.roots[4].cue.kindType == "audio"
        }
        let fromToolbar = try XCTUnwrap(store.model?.cue(wc.cueList.roots[4].id))
        XCTAssertEqual(fromToolbox.raw["kind"], fromToolbar.raw["kind"], "one cue, whichever way it was made")
        XCTAssertEqual(fromToolbox.raw["armed"], fromToolbar.raw["armed"])
        let toolbarUndone = await store.undo()
        guard case .success = toolbarUndone else { return XCTFail("undo") }
        await assertEventually("the toolbar's cue is undone first") { self.wc.cueList.roots.count == 4 }

        // One undo takes it away.
        let undone = await store.undo()
        guard case .success = undone else { return XCTFail("undo") }
        await assertEventually("the Audio cue is gone") { self.wc.cueList.roots.count == 3 }

        // A drag onto the list: the drop is taken where it lands, here between the 2nd and 3rd cue.
        let outline = wc.cueList.outlineView
        let drag = ToolbarDrag(try XCTUnwrap(wc.toolbox.dragItem(row: try row(of: .audio))))
        XCTAssertEqual(
            wc.cueList.outlineView(outline, validateDrop: drag, proposedItem: nil, proposedChildIndex: 2), .copy)
        XCTAssertTrue(wc.cueList.outlineView(outline, acceptDrop: drag, item: nil, childIndex: 2))
        await assertEventually("an Audio cue at the drop position") {
            self.wc.cueList.roots.count == 4 && self.wc.cueList.roots[2].cue.kindType == "audio"
        }
    }

    /// Toolbox open; dragging Video above Audio puts the rows in the new order, the Cues menu lists them
    /// so, the toolbar keeps its own order, and Cmd-1 adds a Video cue (the number keys stay with the
    /// first rows).
    func testDraggingVideoAboveAudioReordersTheToolboxAndTheCuesMenuAndMovesCommandOne() async throws {
        wc.setVisible(.toolbox, true)
        let toolbarBefore = CueToolbarView.kinds
        let oneBefore = try XCTUnwrap(openCuesMenu().items.first { $0.keyEquivalent == "1" })
        XCTAssertEqual(oneBefore.representedObject as? String, "audio")

        try dragRow(.video, above: try row(of: .audio))
        XCTAssertEqual(Array(wc.toolbox.kinds.prefix(3)), [.group, .video, .audio], "the rows moved at once")
        XCTAssertEqual(try cell(1).name.stringValue, loc("cue.type.video"))
        XCTAssertEqual(try cell(1).key.stringValue, "\u{2318}1", "the key stays with the second row")
        XCTAssertEqual(try cell(2).key.stringValue, "\u{2318}2")
        await assertEventually("the workspace holds the order") {
            self.store.toolboxOrder == self.wc.toolbox.kinds
        }
        let saved = store.model?.settings["toolbox_order"]?.arrayValue?.compactMap(\.stringValue)
        XCTAssertEqual(saved?.prefix(3), ["group", "video", "audio"])

        // The Cues menu lists them in that order; Cmd-1 is Video now.
        XCTAssertEqual(Array(cuesMenuKinds().prefix(3)), ["group", "video", "audio"])
        let one = try XCTUnwrap(menus.cues.items.first { $0.keyEquivalent == "1" })
        XCTAssertEqual(one.representedObject as? String, "video")
        XCTAssertEqual(one.keyEquivalentModifierMask, [.command])
        XCTAssertTrue(delegate.validateMenuItem(one))
        delegate.newCue(one)
        await assertEventually("Cmd-1 added a Video cue") {
            self.wc.cueList.roots.map(\.cue.kindType) == ["video"]
        }
        // Every kind has one entry still, and the toolbar has not moved.
        XCTAssertEqual(Set(cuesMenuKinds()), Set(NewCueKind.allCases.map(\.rawValue)))
        XCTAssertTrue(CueToolbarView.kinds.elementsEqual(toolbarBefore, by: { $0 == $1 }), "the toolbar's own order")

        // One undo puts the order back (it is a setting of the show, like the others).
        let undone = await store.undo()
        guard case .success = undone else { return XCTFail("undo") }
        await assertEventually("the first reorder is undone") { self.store.toolboxOrder == self.wc.toolbox.kinds }
        let undoneAgain = await store.undo()
        guard case .success = undoneAgain else { return XCTFail("undo") }
        await assertEventually("the default order is back") {
            self.store.toolboxOrder == ToolboxOrder.defaultOrder && self.wc.toolbox.kinds == ToolboxOrder.defaultOrder
        }
        XCTAssertEqual(Array(cuesMenuKinds().prefix(4)), ["group", "audio", "mic", "video"])
    }

    /// A drop that moves nothing, an unknown row and a drag from outside change nothing and send nothing.
    func testADropThatMovesNothingOrIsNotAToolboxRowChangesNothing() throws {
        wc.setVisible(.toolbox, true)
        let table = wc.toolbox.table
        var sent = 0
        wc.toolbox.onReorder = { _ in sent += 1 }
        // Audio dropped above itself or above the row after it stays where it is.
        XCTAssertFalse(wc.toolbox.move(.audio, above: try row(of: .audio)))
        XCTAssertFalse(wc.toolbox.move(.audio, above: try row(of: .audio) + 1))
        XCTAssertFalse(wc.toolbox.move(.audio, above: 99), "a row past the end is no place")
        XCTAssertFalse(wc.toolbox.move(.audio, above: -1))
        // Something else dragged over it is refused.
        let foreign = NSPasteboardItem()
        foreign.setString("audio", forType: CueToolbarView.dragType)
        let drag = ToolbarDrag(foreign)
        XCTAssertEqual(
            wc.toolbox.tableView(table, validateDrop: drag, proposedRow: 0, proposedDropOperation: .above), [])
        XCTAssertFalse(wc.toolbox.tableView(table, acceptDrop: drag, row: 0, dropOperation: .above))
        XCTAssertEqual(sent, 0)
        XCTAssertEqual(wc.toolbox.kinds, ToolboxOrder.defaultOrder)
    }

    /// The window narrow and short, the list scrolled: the Toolbox keeps its width, the cue list gives up the
    /// room, nothing is drawn outside the window, and the list of cue types scrolls when the window is short.
    func testANarrowShortWindowKeepsTheToolboxWidthAndScrollsItsRows() async throws {
        _ = await addMemos(14)
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: .zero, size: window.minSize), display: false)
        settle()
        let outline = wc.cueList.outlineView
        outline.scrollRowToVisible(outline.numberOfRows - 1)
        let listWidth = wc.cueList.view.frame.width

        wc.setVisible(.toolbox, true)
        settle()
        XCTAssertEqual(wc.toolbox.frame.width, ToolboxView.width, accuracy: 0.5, "the Toolbox keeps its width")
        XCTAssertEqual(wc.cueList.view.frame.width, listWidth - ToolboxView.width, accuracy: 1, "the list gave it up")
        let content = try XCTUnwrap(window.contentView).bounds
        for view in [wc.toolbox as NSView, wc.cueList.view, wc.topColumn] {
            let frame = view.convert(view.bounds, to: nil)
            XCTAssertTrue(content.insetBy(dx: -1, dy: -1).contains(frame), "\(type(of: view)) is inside the window")
        }
        XCTAssertGreaterThanOrEqual(wc.cueList.view.frame.height, WorkspaceWindowController.minCueListHeight)
        let scroll = wc.toolbox.scroll
        XCTAssertGreaterThan(
            try XCTUnwrap(scroll.documentView).frame.height, scroll.contentSize.height, "more rows than room")
        // The last row can be reached.
        let last = wc.toolbox.table.numberOfRows - 1
        wc.toolbox.table.scrollRowToVisible(last)
        settle()
        XCTAssertTrue(
            scroll.contentView.bounds.intersects(wc.toolbox.table.rect(ofRow: last)), "scrolled to the last row")
        XCTAssertGreaterThan(scroll.contentView.bounds.origin.y, 0)
        XCTAssertGreaterThan(outline.visibleRect.minY, 0, "the cue list keeps its own scroll")
    }

    /// Show Mode: Cmd-K does nothing and no Toolbox is shown; a Toolbox open in Edit Mode closes on entering
    /// Show Mode, the cue list takes its room, and it comes back when Show Mode ends.
    func testShowModeHidesTheToolboxAndCommandKDoesNothingThere() async throws {
        wc.setVisible(.toolbox, true)
        settle()
        let narrow = wc.cueList.view.frame.width
        let item = try viewItem()
        wc.setShowMode(true)
        await assertEventually("Show Mode") { self.wc.isShowMode && self.wc.toolbox.isHidden }
        settle()
        XCTAssertGreaterThan(wc.cueList.view.frame.width, narrow, "the cue list took the room")
        XCTAssertEqual(wc.footer.toggles[.toolbox]?.state, .off)
        XCTAssertEqual(wc.footer.toggles[.toolbox]?.isEnabled, false)
        XCTAssertFalse(delegate.validateMenuItem(item), "Cmd-K is off")
        app.toggleLayout(.toolbox)
        wc.setVisible(.toolbox, true)
        XCTAssertTrue(wc.toolbox.isHidden, "nothing opens it")
        XCTAssertNil(wc.toolbox.dragItem(row: 0), "and no row is dragged")
        wc.toolbox.add(row: 1)
        await sync()
        XCTAssertTrue(wc.cueList.roots.isEmpty, "nothing was added")

        wc.setShowMode(false)
        await assertEventually("Edit Mode") { !self.wc.isShowMode && !self.wc.toolbox.isHidden }
        XCTAssertEqual(wc.footer.toggles[.toolbox]?.state, .on)
        XCTAssertTrue(delegate.validateMenuItem(item))
    }

    /// A cue is playing: adding a cue from the Toolbox leaves it playing and the playhead where it is,
    /// as the toolbar does.
    func testAddingFromTheToolboxLeavesAPlayingCueAndThePlayheadAlone() async throws {
        let files = try tempFiles(["a.wav", "b.wav"])
        let added = await wc.editor.addFiles(files, parent: nil, index: 0)
        let playing = try XCTUnwrap(added.first)
        await assertEventually("both cues are listed") { self.wc.cueList.roots.count == 2 }
        wc.cueList.selectAsUser([playing])
        await app.perform(.startSelected, on: wc, cues: [playing]).value
        try await engine.advance(seconds: 0.1)
        await sync()
        await assertEventually("the cue plays") { self.store.anyPlaying(in: [playing]) }

        // From the Toolbox, then from the toolbar: each leaves the cue playing, and the playhead goes
        // where the new cue's selection takes it (the lock-playhead setting is on), the same both ways.
        wc.setVisible(.toolbox, true)
        try doubleClick(.memo)
        await assertEventually("a Memo cue after the playing one") {
            self.wc.cueList.roots.count == 3 && self.wc.cueList.roots[1].cue.kindType == "memo"
        }
        let viaToolbox = wc.cueList.roots[1].id
        await assertEventually("the playhead went to it") { self.store.playheads[self.list] == viaToolbox }
        try await engine.advance(seconds: 0.1)
        await sync()
        XCTAssertTrue(store.anyPlaying(in: [playing]), "the cue plays on")
        XCTAssertEqual(wc.cueList.roots[0].id, playing, "and stays where it was")

        let memoGroup = try XCTUnwrap(CueToolbarView.kinds.firstIndex { $0.contains(.memo) })
        let memoSegment = try XCTUnwrap(CueToolbarView.kinds[memoGroup].firstIndex { $0 == .memo })
        wc.cueToolbar.add(group: memoGroup, segment: memoSegment)
        await assertEventually("a Memo cue from the toolbar after it") {
            self.wc.cueList.roots.count == 4 && self.wc.cueList.roots[2].cue.kindType == "memo"
        }
        let viaToolbar = wc.cueList.roots[2].id
        await assertEventually("the playhead went to it as well") { self.store.playheads[self.list] == viaToolbar }
        XCTAssertTrue(store.anyPlaying(in: [playing]), "the cue still plays")
    }

    /// The pure rules: a stored order is read back whole whatever it names, and the number keys stay
    /// with the first rows.
    func testAStoredOrderIsReadBackWholeWhateverItNames() {
        let order = ToolboxOrder.resolve(["video", "nonsense", "video", "go_to", "audio"])
        XCTAssertEqual(Array(order.prefix(3)), [.video, .goto, .audio], "unknown and repeated names are left out")
        XCTAssertEqual(Set(order), Set(NewCueKind.allCases), "no kind goes missing")
        XCTAssertEqual(order.count, NewCueKind.allCases.count)
        XCTAssertEqual(ToolboxOrder.resolve([]), ToolboxOrder.defaultOrder)
        XCTAssertEqual(ToolboxOrder.stored(ToolboxOrder.defaultOrder), [], "the default is stored as nothing")
        XCTAssertEqual(ToolboxOrder.stored(order).prefix(3), ["video", "go_to", "audio"], "core's names")
        XCTAssertEqual(ToolboxOrder.moving([.group, .audio, .video], from: 2, above: 1), [.group, .video, .audio])
        XCTAssertEqual(ToolboxOrder.moving([.group, .audio, .video], from: 0, above: 3), [.audio, .video, .group])
        XCTAssertEqual(ToolboxOrder.moving([.group, .audio], from: 5, above: 0), [.group, .audio])
        XCTAssertEqual(
            Set(ToolboxOrder.groups.flatMap { $0 }), Set(NewCueKind.allCases), "every kind has a default place")
    }
}
