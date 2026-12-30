// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// A playlist that crossfades, in the app on the real engine: the Playlist tab and the mark in the cue list.
@MainActor
final class PlaylistCrossfadeTests: XCTestCase {
    /// The cues of `mac/TestShows/Playlist`: a playlist of three 10 s tones, and one with its crossfade on
    /// whose second child is shorter than it.
    private static func id(_ n: Int) -> ModelID { ModelID(String(format: "00001052-0000-4000-8000-%012d", n)) }
    private let house = id(10)
    private let air = id(11)
    private let march = id(12)
    private let waltz = id(13)
    private let interval = id(20)
    private let chime = id(22)

    private var rig: Rig!
    private var wc: WorkspaceWindowController!
    private var store: WorkspaceStore { rig.store }
    private var vc: InspectorViewController { wc.inspector }
    private var panel: PlaylistPanel { vc.playlist }

    override func setUp() async throws {
        rig = try await Rig.open("Playlist") { folder in
            for (name, seconds) in [("a", 10.0), ("b", 10), ("c", 10), ("short", 1)] {
                try writeTestMedia(folder.appendingPathComponent("media/\(name).wav"), seconds: seconds)
            }
        }
        wc = WorkspaceWindowController(store: rig.store)
        wc.presentSheet = { _ in }
        wc.window?.setContentSize(NSSize(width: 1200, height: 800))
        await assertEventually("the show is up and its files are read") {
            self.wc.cueList.listID != nil && self.store.mediaDurations[self.waltz]?.duration == 10
                && self.store.problems[self.chime] != nil
        }
    }

    override func tearDown() async throws {
        wc?.window?.close()
        rig?.client.stop()
        (wc, rig) = (nil, nil)
    }

    // MARK: Using the app

    private var tabs: [String] { vc.tabView.tabViewItems.compactMap { $0.identifier as? String } }

    private func select(_ cues: [ModelID], tab: String = "playlist") async throws {
        wc.cueList.selectAsUser(cues)
        await assertEventually("the inspector shows them") { self.vc.shownIDs == cues && self.tabs.contains(tab) }
        // Asked for by a name it does not have, the tab view would raise and end the whole run.
        vc.tabView.selectTabViewItem(at: try XCTUnwrap(tabs.firstIndex(of: tab), "no tab \(tab)"))
        wc.window?.contentView?.layoutSubtreeIfNeeded()
    }

    private func type(_ field: NSTextField, _ text: String, line: UInt = #line) throws {
        XCTAssertTrue(field.isEnabled && !field.isHiddenOrHasHiddenAncestor, "it can be typed in", line: line)
        XCTAssertTrue(field.window?.makeFirstResponder(field) == true, line: line)
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView, line: line)
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
        editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
    }

    private func choose(_ popup: NSPopUpButton, _ title: String, line: UInt = #line) throws {
        XCTAssertTrue(popup.isEnabled, line: line)
        let at = popup.indexOfItem(withTitle: title)
        XCTAssertGreaterThanOrEqual(at, 0, "\(title) is offered", line: line)
        popup.selectItem(at: at)
        _ = popup.target?.perform(popup.action, with: popup)
    }

    private func mouse(_ type: NSEvent.EventType, _ at: NSPoint) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: panel.graph.convert(at, to: nil), modifierFlags: [], timestamp: 0,
                windowNumber: panel.graph.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
    }

    /// Presses the graph at `from`, on whatever view is under the pointer there, and drags to each of `to`.
    private func drag(from: NSPoint, to: [NSPoint] = [], line: UInt = #line) throws {
        let frame = try XCTUnwrap(panel.graph.superview, line: line)
        XCTAssertFalse(panel.graph.isHiddenOrHasHiddenAncestor, "the graph is on screen", line: line)
        let hit = try XCTUnwrap(
            panel.graph.hitTest(frame.convert(from, from: panel.graph)),
            "nothing under \(from) in \(panel.graph.bounds), tab \(vc.tabView.selectedTabViewItem?.identifier ?? "-")",
            line: line)
        hit.mouseDown(with: try mouse(.leftMouseDown, from))
        for at in to { hit.mouseDragged(with: try mouse(.leftMouseDragged, at)) }
        hit.mouseUp(with: try mouse(.leftMouseUp, to.last ?? from))
    }

    /// The place in the graph of `t` across it and the height `v`.
    private func place(_ t: Double, _ v: Double) -> NSPoint {
        let box = panel.graph.bounds.insetBy(dx: panel.graph.fall.margin, dy: panel.graph.fall.margin)
        return NSPoint(x: box.minX + box.width * t, y: box.minY + 1 + (box.height - 2) * v)
    }

    private func crossfade(_ cue: ModelID) -> PlaylistCrossfade {
        PlaylistCrossfade(json: store.model?.cue(cue)?.raw["kind"]?["crossfade"])
    }

    /// What the tab draws, for the undo and redo of a change.
    private var drawn: [String] {
        [
            "\(panel.onCheck.state.rawValue)", panel.timeField.stringValue, panel.outPopup.titleOfSelectedItem ?? "",
            panel.inPopup.titleOfSelectedItem ?? "", panel.outLabel.stringValue, panel.inLabel.stringValue,
            "\(panel.graph.isHidden)", "\(panel.graph.fall.shape) \(String(describing: panel.graph.fall.span))",
            "\(panel.graph.rise.shape) \(String(describing: panel.graph.rise.span))",
        ]
    }

    /// `action` changes the crossfade in one undo step: undo draws what stood before, redo what it made.
    private func inOneStep(_ what: String, line: UInt = #line, _ action: () throws -> Void) async throws {
        let (before, was) = (crossfade(house), drawn)
        try action()
        await assertEventually("\(what): the engine holds it", line: line) {
            self.crossfade(self.house) != before && self.vc.pendingKinds.isEmpty
        }
        let (after, made) = (crossfade(house), drawn)
        XCTAssertNotEqual(made, was, "\(what): drawn", line: line)
        _ = await store.undo()
        await assertEventually("\(what): one undo", line: line) { self.crossfade(self.house) == before }
        XCTAssertEqual(drawn, was, "\(what): the drawing after undo", line: line)
        _ = await store.redo()
        await assertEventually("\(what): redo", line: line) { self.crossfade(self.house) == after }
        XCTAssertEqual(drawn, made, "\(what): the drawing after redo", line: line)
    }

    // MARK: What the list shows

    private func statusCell(_ id: ModelID) -> CueCell? {
        let list = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = list.row(forItem: node)
        let column = list.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard row >= 0, column >= 0 else { return nil }
        return list.view(atColumn: column, row: row, makeIfNecessary: true) as? CueCell
    }

    /// The drawing in the row's state slot; nil with none or no such row.
    private func mark(_ id: ModelID) -> Icon? {
        guard let cell = statusCell(id), !cell.images[1].isHidden else { return nil }
        return cell.drawnMark(1)?.icon
    }

    // MARK: Flows

    /// Flow `the_playlist_tab_edits_undo_and_show_mode`.
    func testThePlaylistTabEditsUndoAndShowMode() async throws {
        try await select([house])
        XCTAssertEqual(tabs, ["basics", "triggers", "mode", "playlist"])
        let live: [NSControl] = [panel.timeField, panel.outPopup, panel.inPopup, panel.resetButton]
        XCTAssertTrue(live.allSatisfy { !$0.isEnabled }, "off: greyed")
        XCTAssertEqual(panel.timeField.stringValue, CueTime.precise(3), "the time it would take is shown")
        XCTAssertTrue(panel.graph.isHidden, "and no graph")

        try await inOneStep("the tick") { panel.onCheck.performClick(nil) }
        XCTAssertTrue(live.allSatisfy(\.isEnabled))
        XCTAssertFalse(panel.graph.isHidden)
        XCTAssertEqual(panel.outPopup.titleOfSelectedItem, loc("fade.shape.s_curve"))
        XCTAssertEqual(panel.inPopup.titleOfSelectedItem, loc("fade.shape.s_curve"))

        try await inOneStep("5 typed") { try type(panel.timeField, "5") }
        XCTAssertEqual(crossfade(house).duration, 5)
        XCTAssertEqual(panel.outLabel.stringValue, String(format: loc("playlist.crossfade.out.length"), "5.0"))
        XCTAssertEqual(panel.graph.fall.timeLabels[5], "2.5", "the graph's times")
        try type(panel.timeField, "soon")
        XCTAssertEqual(panel.timeField.stringValue, CueTime.precise(5), "put back")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.time"))

        // An S-curve takes no points: a press on it changes nothing.
        try drag(from: place(0.5, 0.5))
        XCTAssertNil(panel.graph.chosen)
        try await inOneStep("custom") { try choose(panel.outPopup, loc("fade.shape.custom")) }
        XCTAssertEqual(crossfade(house).fadeIn, .init(), "the other side keeps its own")
        // Pressed on the yellow curve (now straight), dragged, let go: a point there, all of it one step.
        try await inOneStep("a point added and dragged") {
            try drag(from: place(0.3, 0.7), to: [place(0.35, 0.8), place(0.4, 0.9)])
        }
        var points = crossfade(house).fadeOut.shape.points
        XCTAssertEqual(points.count, 1)
        XCTAssertEqual(try XCTUnwrap(points.first).t, 0.4, accuracy: 0.01)
        XCTAssertEqual(try XCTUnwrap(points.first).v, 0.9, accuracy: 0.02)
        try drag(from: place(0.4, 0.9))
        XCTAssertTrue(panel.graph.chosen === panel.graph.fall)
        XCTAssertTrue(panel.graph.rise.isDotted, "the other curve is dotted")
        XCTAssertFalse(panel.graph.fall.isDotted)
        XCTAssertFalse(panel.pointTimeField.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(try XCTUnwrap(CueTime.parse(panel.pointTimeField.stringValue)), 2, accuracy: 0.05)
        try await inOneStep("its time typed") { try type(panel.pointTimeField, "1") }
        try drag(from: place(0.2, points[0].v))
        try await inOneStep("its level typed") { try type(panel.pointLevelField, "25%") }
        points = crossfade(house).fadeOut.shape.points
        XCTAssertEqual(try XCTUnwrap(points.first).t, 0.2, accuracy: 1e-9)
        XCTAssertEqual(try XCTUnwrap(points.first).v, 0.25, accuracy: 1e-9)

        // An end of the blue curve, whose shape takes no points, is moved in time all the same.
        try await inOneStep("an end moved") { try drag(from: place(0, 0), to: [place(0.1, 0.4), place(0.2, 0.9)]) }
        XCTAssertEqual(crossfade(house).fadeIn.start, 0.2, accuracy: 0.01)
        XCTAssertEqual(crossfade(house).fadeIn.end, 1)
        XCTAssertEqual(panel.inLabel.stringValue, String(format: loc("playlist.crossfade.in.length"), "4.0"))
        XCTAssertTrue(panel.graph.chosen === panel.graph.rise, "one is chosen in the whole graph")
        XCTAssertTrue(panel.pointLevelField.isHiddenOrHasHiddenAncestor, "an end has no level to set")
        try await inOneStep("the end's time typed") { try type(panel.pointTimeField, "2") }
        XCTAssertEqual(crossfade(house).fadeIn.start, 0.4, accuracy: 1e-9)

        // Beside both curves nothing is chosen; Delete takes the point pressed last.
        try drag(from: place(0.95, 0.5))
        XCTAssertNil(panel.graph.chosen)
        XCTAssertTrue(panel.pointTimeField.isHiddenOrHasHiddenAncestor)
        try drag(from: place(0.2, 0.25))
        try await inOneStep("the point removed") {
            let delete = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                    characters: "\u{7F}", charactersIgnoringModifiers: "\u{7F}", isARepeat: false, keyCode: 51))
            try XCTUnwrap(wc.window?.firstResponder).keyDown(with: delete)
        }
        XCTAssertEqual(crossfade(house).fadeOut.shape.points, [])

        try await inOneStep("the reset") { panel.resetButton.performClick(nil) }
        var fresh = PlaylistCrossfade()
        fresh.on = true
        XCTAssertEqual(crossfade(house), fresh, "3 s and S-curves, still on")

        // While it plays, a new time counts from the next join: the second cue starts 2 s before the first ends.
        guard case .success = await store.transport(.start(cue: house)) else { return XCTFail("start") }
        try await rig.advance(1)
        try type(panel.timeField, "2")
        await assertEventually { self.crossfade(self.house).duration == 2 }
        try await rig.advance(6.7)
        XCTAssertNotEqual(store.cueStates[march]?.state, .running, "3 s before the end nothing starts any more")
        try await rig.advance(0.6)
        await assertEventually("the second plays") { self.store.cueStates[self.march]?.state == .running }

        // Show Mode puts the docked inspector away; popped out it stays, to be read.
        wc.popOutInspector(present: false)
        wc.inspectorWindow?.window?.layoutIfNeeded()
        await wc.requestShowMode(true)
        await assertEventually { self.wc.isShowMode }
        let locked = live + [panel.onCheck, vc.groupLoopCheck, vc.groupShuffleCheck]
        XCTAssertTrue(locked.allSatisfy { !$0.isEnabled }, "Show Mode: read, not changed")
        XCTAssertEqual(panel.timeField.stringValue, CueTime.precise(2))
        XCTAssertFalse(panel.graph.isHidden, "the graph can be read")
        let sent = rig.wire.commands.count
        let held = crossfade(house)
        try drag(from: place(0, 1), to: [place(0.3, 1)])
        XCTAssertNil(panel.graph.chosen)
        XCTAssertEqual(rig.wire.commands.count, sent, "nothing is sent")
        XCTAssertEqual(crossfade(house), held)
    }

    /// A point put on one curve while a point of the other is chosen: only the new one is chosen, its place is
    /// what the boxes show, and Delete takes it alone.
    func testAPointAddedToTheOtherCurveIsTheOnlyOneChosen() async throws {
        try await select([house])
        panel.onCheck.performClick(nil)
        try choose(panel.outPopup, loc("fade.shape.custom"))
        try choose(panel.inPopup, loc("fade.shape.linear"))
        await assertEventually { self.crossfade(self.house).fadeIn.shape.type == "linear" }
        try drag(from: place(0.3, 0.7))
        XCTAssertTrue(panel.graph.chosen === panel.graph.fall)
        try drag(from: place(0.2, 0.2))
        XCTAssertNil(panel.graph.fall.chosenPlace, "the yellow point is let go")
        XCTAssertTrue(panel.graph.chosen === panel.graph.rise)
        XCTAssertTrue(panel.graph.fall.isDotted)
        XCTAssertFalse(panel.graph.rise.isDotted)
        XCTAssertEqual(try XCTUnwrap(CueTime.parse(panel.pointTimeField.stringValue)), 0.6, accuracy: 0.03)
        await assertEventually { self.crossfade(self.house).fadeIn.shape.points.count == 1 }
        XCTAssertEqual(crossfade(house).fadeOut.shape.points.count, 1)
        XCTAssertTrue(panel.graph.rise.removeChosen())
        await assertEventually { self.crossfade(self.house).fadeIn.shape.points.isEmpty }
        XCTAssertEqual(crossfade(house).fadeOut.shape.points.count, 1)
    }

    /// A chosen point is let go when its curve takes a shape without points: no boxes, nothing dotted, and
    /// Delete takes nothing that is not drawn.
    func testAPointIsLetGoWhenItsShapeHasNone() async throws {
        try await select([house])
        panel.onCheck.performClick(nil)
        try choose(panel.outPopup, loc("fade.shape.custom"))
        await assertEventually { self.crossfade(self.house).fadeOut.shape.type == "custom" }
        try drag(from: place(0.3, 0.7), to: [place(0.4, 0.9)])
        await assertEventually { self.crossfade(self.house).fadeOut.shape.points.count == 1 }
        XCTAssertFalse(panel.pointTimeField.isHiddenOrHasHiddenAncestor)
        XCTAssertTrue(panel.graph.rise.isDotted)

        try choose(panel.outPopup, loc("fade.shape.s_curve"))
        await assertEventually { self.crossfade(self.house).fadeOut.shape.type == "s_curve" }
        XCTAssertTrue(panel.pointTimeField.isHiddenOrHasHiddenAncestor, "no time box")
        XCTAssertTrue(panel.pointLevelField.isHiddenOrHasHiddenAncestor, "no level box")
        XCTAssertFalse(panel.graph.rise.isDotted)
        let window = try XCTUnwrap(wc.window)
        window.sendEvent(
            try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: "\u{7F}",
                    charactersIgnoringModifiers: "\u{7F}", isARepeat: false, keyCode: 51)))

        try choose(panel.outPopup, loc("fade.shape.custom"))
        await assertEventually {
            self.crossfade(self.house).fadeOut.shape.type == "custom" && self.vc.pendingKinds.isEmpty
        }
        XCTAssertEqual(crossfade(house).fadeOut.shape.points.count, 1, "the point is still there")
    }

    /// The same flow's last part: two playlists chosen show what differs as mixed, and a change sets that part
    /// alone on both.
    func testThePlaylistTabEditsSeveralShowsWhatDiffersAndChangesItAlone() async throws {
        try await select([house])
        vc.groupLoopCheck.performClick(nil)
        await assertEventually { self.vc.groupLoopCheck.state == .on && self.vc.pendingKinds.isEmpty }
        try await select([interval])
        try choose(panel.inPopup, loc("fade.shape.linear"))
        await assertEventually { self.crossfade(self.interval).fadeIn.shape.type == "linear" }

        try await select([house, interval])
        XCTAssertEqual(tabs, ["basics", "triggers", "mode", "playlist"])
        XCTAssertEqual(vc.groupLoopCheck.state, .mixed)
        XCTAssertEqual(vc.groupShuffleCheck.state, .off)
        XCTAssertEqual(panel.onCheck.state, .mixed)
        XCTAssertEqual(panel.timeField.stringValue, "")
        XCTAssertEqual(panel.timeField.placeholderString, loc("inspector.mixed"))
        XCTAssertEqual(panel.inPopup.titleOfSelectedItem, loc("inspector.mixed"))
        XCTAssertEqual(panel.outPopup.titleOfSelectedItem, loc("fade.shape.s_curve"), "the same on both")
        XCTAssertFalse(panel.timeField.isEnabled, "not on for both")
        XCTAssertTrue(panel.graph.isHidden, "their curves differ")

        panel.onCheck.performClick(nil)
        await assertEventually("on for both") { self.crossfade(self.house).on && self.panel.onCheck.state == .on }
        XCTAssertEqual(crossfade(house).duration, 3, "each keeps its time")
        XCTAssertEqual(crossfade(interval).duration, 2)
        XCTAssertTrue(panel.timeField.isEnabled)
        try type(panel.timeField, "1.5")
        await assertEventually { [self.house, self.interval].allSatisfy { self.crossfade($0).duration == 1.5 } }
        XCTAssertEqual(crossfade(interval).fadeIn.shape.type, "linear", "and its curves")
        XCTAssertEqual(crossfade(house).fadeIn.shape.type, "s_curve")
        try choose(panel.inPopup, loc("fade.shape.linear"))
        await assertEventually("alike now, so drawn") { !self.panel.graph.isHidden }
        _ = await store.undo()
        await assertEventually("one step for both") { self.crossfade(self.interval).fadeIn.shape.type == "linear" }
        await assertEventually { self.crossfade(self.house).fadeIn.shape.type == "s_curve" }

        // A Memo among them has no such tab.
        wc.cueList.selectAsUser([house, Self.id(30)])
        await assertEventually { self.tabs == ["basics", "triggers"] }
    }

    /// The tab's controls, each whole, inside the page and clear of the graph.
    private func assertNothingIsCut(_ when: String, line: UInt = #line) throws {
        let page = try XCTUnwrap(vc.tabView.selectedTabViewItem?.view, line: line)
        page.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertFalse(page.hasAmbiguousLayout, when, line: line)
        let graph = panel.graph.convert(panel.graph.bounds, to: page)
        XCTAssertGreaterThan(graph.width, 100, "\(when): the graph has room", line: line)
        let controls: [NSView] = [
            vc.groupShuffleCheck, vc.groupLoopCheck, panel.onCheck, panel.timeField, panel.resetButton,
            panel.outLabel, panel.outPopup, panel.inLabel, panel.inPopup, panel.pointTimeField, panel.pointLevelField,
        ]
        var frames: [(NSView, NSRect)] = []
        for c in controls {
            XCTAssertFalse(c.isHiddenOrHasHiddenAncestor, "\(when): \(c.accessibilityIdentifier())", line: line)
            let frame = c.convert(c.bounds, to: page)
            let name = "\(when): \(c.accessibilityIdentifier()) \(frame) \((c as? NSTextField)?.stringValue ?? "")"
            XCTAssertTrue(page.bounds.insetBy(dx: -1, dy: -1).contains(frame), "\(name) in \(page.bounds)", line: line)
            XCTAssertLessThanOrEqual(frame.maxX, graph.minX, name, line: line)
            if (c as? NSTextField)?.isEditable != true {
                XCTAssertGreaterThanOrEqual(frame.width, c.intrinsicContentSize.width - 0.5, "\(name) cut", line: line)
            }
            for (other, at) in frames {
                let over = at.intersection(frame)
                XCTAssertFalse(
                    over.width > 0.5 && over.height > 0.5, "\(name) over \(other.accessibilityIdentifier())", line: line
                )
            }
            frames.append((c, frame))
        }
    }

    /// Flow `narrow_window_and_the_crossfade_mark`.
    func testNarrowWindowAndTheCrossfadeMark() async throws {
        let window = try XCTUnwrap(wc.window)
        try await select([house])
        panel.onCheck.performClick(nil)
        await assertEventually { self.crossfade(self.house).on }
        try choose(panel.outPopup, loc("fade.shape.custom"))
        await assertEventually { self.crossfade(self.house).fadeOut.shape.type == "custom" }
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        for sidebar in [false, true] {
            wc.setVisible(.sidebar, sidebar)
            window.layoutIfNeeded()
            try drag(from: place(0.5, 0.5))
            XCTAssertNotNil(panel.graph.chosen, "a point is chosen, so its boxes are shown")
            XCTAssertEqual(window.frame.size, window.minSize)
            try assertNothingIsCut("the least window, sidebar \(sidebar)")
        }
        wc.popOutInspector(present: false)
        let popped = try XCTUnwrap(wc.inspectorWindow?.window)
        for size in [InspectorWindowController.leastContentSize, NSSize(width: 1300, height: 420)] {
            popped.setContentSize(size)
            popped.layoutIfNeeded()
            try drag(from: place(0.5, 0.5))
            try assertNothingIsCut("popped out at \(size)")
        }
        wc.popInInspector()
        window.setContentSize(NSSize(width: 1200, height: 800))
        window.layoutIfNeeded()

        guard case .success = await store.transport(.start(cue: house)) else { return XCTFail("start") }
        try await rig.advance(6)
        await assertEventually("the first plays") { self.mark(self.air) == .stateRunning }
        try await rig.advance(2)
        await assertEventually("the leaving row is marked") { self.mark(self.air) == .stateCrossfading }
        XCTAssertEqual(mark(march), .stateRunning, "the arriving one simply plays")
        XCTAssertEqual(mark(house), .stateRunning, "and so does the group")
        XCTAssertEqual(statusCell(air)?.images[1].accessibilityLabel(), loc("cue.state.crossfading"))
        XCTAssertEqual(statusCell(air)?.drawnMark(1)?.colour, MarkColour.caution)
        let node = try XCTUnwrap(wc.cueList.node(air))
        XCTAssertTrue(wc.cueList.spokenRow(node).contains(loc("spoken.crossfading")))
        XCTAssertEqual(store.stateMark(air).style, .crossfading, "the sidebar's row and a tile too")

        // Scrolled out of view and back, and with the group closed and opened again.
        let list = wc.cueList.outlineView
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        window.layoutIfNeeded()
        list.scrollRowToVisible(list.numberOfRows - 1)
        XCTAssertFalse(list.visibleRect.contains(list.rect(ofRow: list.row(forItem: node))), "out of view")
        list.scrollRowToVisible(list.row(forItem: node))
        XCTAssertEqual(mark(air), .stateCrossfading)
        let group = try XCTUnwrap(wc.cueList.node(house))
        list.collapseItem(group)
        XCTAssertNil(statusCell(air), "its row is gone")
        XCTAssertEqual(mark(house), .stateRunning, "the closed group plays")
        list.expandItem(group)
        XCTAssertEqual(mark(air), .stateCrossfading)

        guard case .success = await store.transport(.pause(cue: house)) else { return XCTFail("pause") }
        try await rig.advance(0.5)
        await assertEventually("both read paused") {
            [self.air, self.march, self.house].allSatisfy { self.mark($0) == .statePaused }
        }
        guard case .success = await store.transport(.resume(cue: house)) else { return XCTFail("resume") }
        try await rig.advance(0.3)
        await assertEventually("on its way out again") { self.mark(self.air) == .stateCrossfading }

        // Another window on the show, opened now, is told of it with the rest.
        let late = Rig(engine: rig.testEngine, workspace: rig.doc)
        let connected = await late.connect()
        XCTAssertTrue(connected)
        XCTAssertEqual(late.store.stateMark(air).style, .crossfading)
        XCTAssertEqual(late.store.stateMark(march).style, .style(for: .running))
        late.store.clearRuntime()
        XCTAssertTrue(late.store.crossfadingOut.isEmpty, "the engine is gone, and its marks")
        late.client.stop()

        try await rig.advance(3)
        await assertEventually("it has gone") { self.mark(self.air) == nil }
        XCTAssertEqual(mark(march), .stateRunning)
    }

    /// An auditioned playlist's cue on its way out keeps the audition mark: it never reads as heard in the house.
    func testAnAuditionedCueOnItsWayOutStillReadsAsAnAudition() async throws {
        try await select([house])
        panel.onCheck.performClick(nil)
        await assertEventually { self.crossfade(self.house).on }
        guard case .success = await store.transport(.start(cue: house, audition: true)) else { return XCTFail("start") }
        try await rig.advance(8)
        await assertEventually("on its way out") { self.store.crossfadingOut.contains(self.air) }
        XCTAssertEqual(mark(air), .audition)
    }

    /// A child shorter than the crossfade: a red cross in the list whose tooltip says why, and the same reason
    /// in Warnings; a shorter crossfade mends it.
    func testAChildShorterThanTheCrossfadeSaysWhyInTheListAndWarnings() async throws {
        let why = loc("problem.shorter_than_crossfade")
        await assertEventually { self.mark(self.chime) == .stateBroken }
        XCTAssertEqual(statusCell(chime)?.images[1].toolTip?.contains(why), true)
        let row = try XCTUnwrap(WarningRows.make(store: store).first { $0.cue == chime })
        XCTAssertTrue(row.broken)
        XCTAssertTrue(row.detail.contains(why), row.detail)
        try await select([interval])
        try type(panel.timeField, "0.5")
        await assertEventually("mended") { self.mark(self.chime) == nil }
        XCTAssertNil(WarningRows.make(store: store).first { $0.cue == chime })
    }
}
