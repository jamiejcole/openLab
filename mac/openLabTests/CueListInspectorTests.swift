// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// A cue list chosen in the sidebar's Lists tab shows its own inspector (Basics, Triggers and Timecode). The
/// demo show plus a second list, no engine.
@MainActor
final class CueListInspectorTests: XCTestCase {
    private static let main: ModelID = "00000000-0000-0000-0000-000000000001"
    private static let second: ModelID = "00000000-0000-0000-0000-000000000002"
    private var rig: Rig!

    private func make() throws -> WorkspaceWindowController {
        var snap = try TestSnapshots.show()
        var lists = snap["workspace"]?["cue_lists"]?.arrayValue ?? []
        lists.append(.object(["id": .string(Self.second.raw), "name": .string("Second"), "cues": .array([])]))
        snap["workspace"]?.set("cue_lists", .array(lists))
        rig = try Rig.offline(snap)
        let wc = WorkspaceWindowController(store: rig.store)
        wc.inspector.setSelection([TestSnapshots.intro])
        return wc
    }

    private func pick(_ wc: WorkspaceWindowController, row: Int) {
        wc.sidebar.listTable.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
    }

    private func tabs(_ wc: WorkspaceWindowController) -> [String] {
        wc.inspector.cueListView.tabBar.buttons.map(\.tabID)
    }

    /// Lists tab, click a cue list: the inspector shows that list's name on Basics, and Basics, Triggers
    /// and Timecode, no cue's tabs.
    func testChoosingACueListInTheSidebarShowsItsBasicsTriggersAndTimecodeTabs() throws {
        let wc = try make()
        let inspector = wc.inspector
        XCTAssertTrue(inspector.cueListView.isHidden, "a cue is shown first")
        XCTAssertFalse(inspector.tabView.isHidden)
        pick(wc, row: 1)
        XCTAssertFalse(inspector.cueListView.isHidden)
        XCTAssertTrue(inspector.tabView.isHidden)
        XCTAssertTrue(inspector.tabBar.isHidden)
        XCTAssertEqual(tabs(wc), ["basics", "triggers", CueListInspectorView.timecode])
        XCTAssertEqual(inspector.cueListView.nameField.stringValue, "Second")
        XCTAssertTrue(inspector.cueListView.nameField.isEnabled)
        pick(wc, row: 0)
        XCTAssertEqual(inspector.cueListView.nameField.stringValue, "Main")
    }

    /// The tabs switch: Triggers shows the cue's own Triggers tab in the list's place, Basics comes back with
    /// the name, and a cue chosen after has all its tabs again.
    func testTheCueListInspectorSwitchesBetweenItsTabs() throws {
        let wc = try make()
        pick(wc, row: 1)
        let view = wc.inspector.cueListView
        let triggers = try XCTUnwrap(view.tabBar.buttons.first { $0.tabID == "triggers" })
        triggers.performClick(nil)
        XCTAssertEqual(view.shownTab, "triggers")
        let inspector = wc.inspector
        XCTAssertFalse(inspector.tabView.isHidden)
        XCTAssertEqual(inspector.tabView.selectedTabViewItem?.identifier as? String, "triggers")
        XCTAssertTrue(inspector.tabBar.isHidden, "the list's own tabs stay")
        inspector.view.setFrameSize(NSSize(width: 1000, height: 300))
        inspector.view.layoutSubtreeIfNeeded()
        let field = inspector.hotkeyField
        let point = field.convert(NSPoint(x: field.bounds.midX, y: field.bounds.midY), to: inspector.view.superview)
        XCTAssertTrue(
            inspector.view.hitTest(point)?.isDescendant(of: inspector.tabView) == true,
            "a click on the tab reaches it, not the list view behind it")
        let basics = try XCTUnwrap(view.tabBar.buttons.first { $0.tabID == "basics" })
        basics.performClick(nil)
        XCTAssertEqual(view.shownTab, "basics")
        XCTAssertEqual(view.nameField.stringValue, "Second")
        XCTAssertTrue(inspector.tabView.isHidden)
        wc.sidebar.onSelectCue?(TestSnapshots.intro)
        XCTAssertFalse(inspector.tabView.isHidden)
        XCTAssertGreaterThan(inspector.tabView.numberOfTabViewItems, 2, "the cue's own tabs are back")
    }

    /// Back to cues: a press in the cue list (also on the row already selected) or a cue chosen under a
    /// list in the sidebar shows the cue's tabs again.
    func testAPressInTheCueListShowsCuesAgain() throws {
        let wc = try make()
        pick(wc, row: 1)
        XCTAssertFalse(wc.inspector.cueListView.isHidden)
        let window = try XCTUnwrap(wc.window as? WorkspaceWindow)
        let content = try XCTUnwrap(window.contentView)
        content.layoutSubtreeIfNeeded()
        let inList = wc.cueList.view.convert(
            NSPoint(x: wc.cueList.view.bounds.midX, y: wc.cueList.view.bounds.midY), to: nil)
        let press = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: inList, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        window.onMouseDown?(press)
        XCTAssertTrue(wc.inspector.cueListView.isHidden)
    }

    func testAPressInTheSidebarKeepsTheCueListInspector() throws {
        let wc = try make()
        pick(wc, row: 1)
        let window = try XCTUnwrap(wc.window as? WorkspaceWindow)
        let content = try XCTUnwrap(window.contentView)
        content.layoutSubtreeIfNeeded()
        let inSidebar = wc.sidebar.view.convert(
            NSPoint(x: wc.sidebar.view.bounds.midX, y: wc.sidebar.view.bounds.midY), to: nil)
        let press = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: inSidebar, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        window.onMouseDown?(press)
        XCTAssertFalse(wc.inspector.cueListView.isHidden)
    }

    func testChoosingACueUnderAListShowsTheCueNotTheList() throws {
        let wc = try make()
        pick(wc, row: 1)
        wc.sidebar.onSelectCue?(TestSnapshots.intro)
        XCTAssertTrue(wc.inspector.cueListView.isHidden)
    }

    /// A rename made elsewhere (another window, undo) shows in the open cue list inspector; the list
    /// being deleted leaves it.
    func testTheCueListInspectorFollowsRenamesAndDeletion() throws {
        let wc = try make()
        pick(wc, row: 1)
        let revision = rig.store.revision + 1
        XCTAssertEqual(
            rig.store.receive(
                try ServerMessage.decode(
                    #"{"type":"model_changed","revision":\#(revision),"upserts":[{"type":"cue_list","id":"\#(Self.second)","name":"Elsewhere","index":1}],"deletes":[]}"#
                )), .applied)
        XCTAssertEqual(wc.inspector.cueListView.nameField.stringValue, "Elsewhere")
        XCTAssertEqual(
            rig.store.receive(
                try ServerMessage.decode(
                    #"{"type":"model_changed","revision":\#(revision + 1),"upserts":[],"deletes":[{"type":"cue_list","id":"\#(Self.second)"}]}"#
                )), .applied)
        XCTAssertTrue(wc.inspector.cueListView.isHidden, "a list that is gone leaves the cue list inspector")
    }

    /// Show Mode makes the name read-only; a name typed with no engine is refused, said, and put back.
    func testTheListNameIsReadOnlyInShowModeAndARefusedNameGoesBack() async throws {
        let wc = try make()
        pick(wc, row: 1)
        let view = wc.inspector.cueListView
        view.nameField.stringValue = "Typed"
        view.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: view.nameField))
        await assertEventually { wc.inspector.messageLabel.stringValue != "" }
        XCTAssertEqual(view.nameField.stringValue, "Second", "the model's name is put back")
        wc.setShowMode(true)
        XCTAssertFalse(view.nameField.isEnabled)
    }

    /// T3's usual path: a press in the cue list shows cues again, then a click on the list row that is
    /// still highlighted (no selection change) shows the list's inspector once more.
    func testAClickOnTheAlreadyHighlightedListRowShowsTheCueListInspector() throws {
        let wc = try make()
        pick(wc, row: 0)
        wc.inspector.leaveCueList()
        XCTAssertTrue(wc.inspector.cueListView.isHidden)
        XCTAssertEqual(wc.sidebar.listTable.selectedRow, 0, "the row stays highlighted")
        // A synthesised mouse press does not run the table's tracking loop, so the click is its action
        // (what the table sends on a click) on the row, with the wiring checked beside it.
        let table = wc.sidebar.listTable
        XCTAssertTrue(table.target === wc.sidebar)
        XCTAssertEqual(table.action, #selector(SidebarViewController.listClicked))
        wc.sidebar.chooseList(atRow: 0)
        XCTAssertFalse(wc.inspector.cueListView.isHidden, "the click chose the list again")
    }

    /// M2: Basics draws the list armed (as QLab's does) and the fields a list does not model dim.
    func testTheCueListBasicsDrawsArmedAndDimsTheFieldsItDoesNotHave() throws {
        let wc = try make()
        // The shown list's row is highlighted from the start: a click on it is what shows its inspector.
        wc.sidebar.chooseList(atRow: 0)
        let view = wc.inspector.cueListView
        XCTAssertFalse(view.isHidden)
        XCTAssertEqual(view.nameField.stringValue, "Main")
        XCTAssertEqual(view.armedCheck.state, .on)
        for f in [view.durationField, view.preWaitField, view.postWaitField] as [NSView] {
            XCTAssertEqual(f.alphaValue, InspectorViewController.offAlpha)
        }
        XCTAssertTrue(view.numberField.isEnabled, "a list's number is edited here")
        XCTAssertEqual(view.numberField.alphaValue, 1)
        XCTAssertTrue(view.disarmedLabel.isHidden)
        for c in [view.flaggedCheck, view.autoLoadCheck, view.armedCheck, view.colourPopup] as [NSControl] {
            XCTAssertTrue(c.isEnabled, "a list has it, so it edits")
        }
        XCTAssertTrue(view.notesView.isEditable)
        XCTAssertEqual(view.notesView.enclosingScrollView?.alphaValue, 1)
        XCTAssertEqual(view.nameField.alphaValue, 1)
    }

    /// A list's Basics is laid out as a cue's: Flagged under the colour at the top of the right column, Load
    /// ahead and Armed at its foot, Notes filling the height between; the time fields read milliseconds.
    func testTheCueListBasicsHasTheCuesLayoutAndMillisecondTimes() throws {
        let wc = try make()
        pick(wc, row: 0)
        wc.sidebar.onChooseList?(Self.main)
        let view = wc.inspector.cueListView
        // The inspector at the height it has with the window at its usual size.
        wc.inspector.view.setFrameSize(NSSize(width: 1000, height: 300))
        wc.inspector.view.layoutSubtreeIfNeeded()
        view.layoutSubtreeIfNeeded()
        func frame(_ v: NSView) -> NSRect { view.convert(v.bounds, from: v) }
        XCTAssertGreaterThan(frame(view.colourPopup).minY, frame(view.flaggedCheck).minY, "colour above Flagged")
        let notes = frame(try XCTUnwrap(view.notesView.enclosingScrollView))
        XCTAssertGreaterThan(notes.height, 100, "Notes takes the height")
        XCTAssertLessThan(frame(view.autoLoadCheck).maxY, notes.midY, "Load ahead at the foot")
        XCTAssertLessThan(frame(view.armedCheck).minY, frame(view.autoLoadCheck).minY, "Armed under Load ahead")
        XCTAssertLessThan(frame(view.armedCheck).minY, notes.minY + 30, "Armed is level with the foot of Notes")
        for f in [view.durationField, view.preWaitField, view.postWaitField] {
            XCTAssertEqual(f.stringValue, "00:00.000")
        }
    }
}

/// The cue list's name edited in the inspector, on the real engine: sent as one edit, undone, redone.
@MainActor
final class CueListInspectorEngineTests: XCTestCase {
    func testRenamingTheCueListInTheInspectorIsOneUndoableEdit() async throws {
        let wired = try await Rig.open()
        defer { wired.client.stop() }
        let wc = WorkspaceWindowController(store: wired.store)
        let list = try XCTUnwrap(wired.store.model?.cueLists.first).id
        let before = try XCTUnwrap(wired.store.model?.cueLists.first).name
        // The one list is already the highlighted row, so a click on it changes no selection.
        wc.sidebar.onChooseList?(list)
        let view = wc.inspector.cueListView
        XCTAssertEqual(view.nameField.stringValue, before)
        view.nameField.stringValue = "Front of House"
        view.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: view.nameField))
        await assertEventually { wired.store.model?.cueLists.first?.name == "Front of House" }
        XCTAssertEqual(view.nameField.stringValue, "Front of House")
        XCTAssertEqual(wired.wire.commands.filter { $0.json["type"]?.stringValue == "rename_cue_list" }.count, 1)
        await wc.editor.undo()
        await assertEventually { wired.store.model?.cueLists.first?.name == before }
        XCTAssertEqual(view.nameField.stringValue, before, "the inspector follows the undo")
        XCTAssertEqual(wired.store.model?.cueLists.first?.id, list)
        await wc.editor.redo()
        await assertEventually { wired.store.model?.cueLists.first?.name == "Front of House" }
    }

    /// A refused number's message stays only until a later edit of the list is accepted.
    func testARefusedListNumbersMessageEndsWithTheNextAcceptedEdit() async throws {
        let wired = try await Rig.open()
        defer { wired.client.stop() }
        let wc = WorkspaceWindowController(store: wired.store)
        let list = try XCTUnwrap(wired.store.model?.cueLists.first).id
        let second: ModelID = "00000000-0000-0000-0000-0000000000e3"
        guard case .success = await wired.store.send(command: .addCueList(id: second, name: "Second", index: 1))
        else { return XCTFail("add list") }
        wc.sidebar.onChooseList?(list)
        let view = wc.inspector.cueListView
        type("A1", in: view)
        await assertEventually { wired.store.model?.cueLists.first?.number == "A1" }
        wc.sidebar.onChooseList?(second)
        type("A1", in: view)
        await assertEventually { wc.inspector.messageLabel.stringValue != "" }
        type("B", in: view)
        await assertEventually { wired.store.model?.cueLists.last?.number == "B" }
        await assertEventually { wc.inspector.messageLabel.stringValue == "" }
        // An undo of the accepted edit shows nothing stale either.
        type("A1", in: view)
        await assertEventually { wc.inspector.messageLabel.stringValue != "" }
        await wc.editor.undo()
        await assertEventually { wired.store.model?.cueLists.last?.number == nil }
        await assertEventually { wc.inspector.messageLabel.stringValue == "" }
    }

    private func type(_ text: String, in view: CueListInspectorView) {
        view.numberField.stringValue = text
        view.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: view.numberField))
    }

    /// Select a cue list, type a number in its Basics Number field: it is saved in the model through one
    /// edit, undone and redone like a cue's number; a number another list has is refused, said and put back;
    /// an empty field clears it.
    func testTypingACueListsNumberInTheInspectorIsOneUndoableEdit() async throws {
        let wired = try await Rig.open()
        defer { wired.client.stop() }
        let wc = WorkspaceWindowController(store: wired.store)
        let list = try XCTUnwrap(wired.store.model?.cueLists.first).id
        let second: ModelID = "00000000-0000-0000-0000-0000000000e2"
        guard case .success = await wired.store.send(command: .addCueList(id: second, name: "Second", index: 1))
        else { return XCTFail("add list") }
        wc.sidebar.onChooseList?(list)
        let view = wc.inspector.cueListView
        XCTAssertTrue(view.numberField.isEnabled)
        XCTAssertEqual(view.numberField.stringValue, "")

        type("A1", in: view)
        await assertEventually { wired.store.model?.cueLists.first?.number == "A1" }
        XCTAssertEqual(view.numberField.stringValue, "A1")
        XCTAssertEqual(wired.wire.commands.filter { $0.json["type"]?.stringValue == "set_cue_list_number" }.count, 1)

        await wc.editor.undo()
        await assertEventually { wired.store.model?.cueLists.first?.number == nil }
        XCTAssertEqual(view.numberField.stringValue, "", "the inspector follows the undo")
        await wc.editor.redo()
        await assertEventually { wired.store.model?.cueLists.first?.number == "A1" }
        XCTAssertEqual(view.numberField.stringValue, "A1")

        // Another list's number is refused: said in the inspector, and the field goes back.
        wc.sidebar.onChooseList?(second)
        XCTAssertEqual(view.numberField.stringValue, "")
        type("A1", in: view)
        await assertEventually { wc.inspector.messageLabel.stringValue != "" }
        XCTAssertEqual(view.numberField.stringValue, "")
        XCTAssertNil(wired.store.model?.cueLists.last?.number)

        // Emptying the field clears the number.
        wc.sidebar.onChooseList?(list)
        type("", in: view)
        await assertEventually { wired.store.model?.cueLists.first?.number == nil }
    }
}

/// A cue list or cart started by its own triggers (Q1710 to Q1717, Q1800 to Q1804), as the operator sets and
/// uses them: the app with the real engine, a second list holding a Wait cue beside the Demo show's.
@MainActor
final class CueListTriggerFlowTests: ListWindowHarness {
    private var second: ModelID = "none"
    private var wait: ModelID = "none"
    private var inspector: InspectorViewController { wc.inspector }

    override func setUp() async throws {
        try await super.setUp()
        keyDoc = try XCTUnwrap(app.windows.keys.first)
        app.menuChords = { [] }
        app.isTextEditing = { [unowned self] in
            (app.windows.values.first?.window?.firstResponder as? NSText)?.isEditable == true
        }
        app.isRecordingKey = { [unowned self] in app.windows.values.first?.window?.firstResponder is HotkeyRecorder }
        second = try await addList("Second")
        wait = try await addWait(to: second)
    }

    private func addWait(to list: ModelID, seconds: Double = 600) async throws -> ModelID {
        let id = ModelID(UUID().uuidString.lowercased())
        var cue = try XCTUnwrap(NewCueKind.wait.cueJSON(id: id, patch: nil))
        cue["kind"]?.set("duration", .double(seconds))
        guard case .success = await store.send(command: .addCue(cue, list: list, parent: nil, index: 0)) else {
            throw TestEngineError.refused("add a cue")
        }
        await assertEventually { self.store.model?.cue(id) != nil && self.store.playheads[list] == id }
        return id
    }

    private func event(
        _ chars: String, code: UInt16, type: NSEvent.EventType = .keyDown, repeats: Bool = false
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: type, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: repeats, keyCode: code))
    }

    /// The list's row clicked in the sidebar, then its Triggers tab.
    private func inspectTriggers(of id: ModelID) throws {
        wc.sidebar.onSelectList?(id)
        wc.sidebar.onChooseList?(id)
        let tab = try XCTUnwrap(inspector.cueListView.tabBar.buttons.first { $0.tabID == "triggers" })
        tab.performClick(nil)
        XCTAssertFalse(inspector.tabView.isHidden)
    }

    private func settings(_ id: ModelID) -> JSONValue? {
        store.model?.cueLists.first { $0.id == id }?.settings
    }

    /// The hotkey field clicked and `chars` pressed in it.
    private func recordKey(_ chars: String, code: UInt16) throws {
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(inspector.hotkeyField))
        inspector.hotkeyField.beginCapture()
        let press = try event(chars, code: code)
        XCTAssertTrue(app.handleKeyDown(press) === press, "the key goes to the recorder")
        inspector.hotkeyField.keyDown(with: press)
    }

    private func giveSecondTheKeyK() async throws {
        try inspectTriggers(of: second)
        try recordKey("k", code: 40)
        await assertEventually("stored on the list") {
            self.settings(self.second)?["triggers"]?["hotkey"] == KeyChord("k").hotkeyJSON
        }
        wc.sidebar.onSelectList?(list)
        wc.sidebar.onChooseList?(list)
        inspector.leaveCueList()
        _ = wc.window?.makeFirstResponder(wc.cueList.outlineView)
    }

    private func running(_ id: ModelID) -> Bool { store.cueStates[id]?.state == .running }

    private func hotkeyMessages() async -> Int {
        guard case .success(let ok) = await real.request(.logTail(max: nil)),
            case .logTail(let entries, _, _)? = ok.data
        else { return -1 }
        return entries.filter { $0.kind == "trigger" && $0.message == "hotkey" }.count
    }

    /// Flow: the list chosen in the sidebar, Triggers, a key recorded, the second trigger, the time of day and
    /// the others' fade set: each is stored in the list's settings and shown; Undo takes them back.
    func testTheTriggersTabEditsTheListsOwnSettings() async throws {
        try inspectTriggers(of: second)
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .off, "a new list starts by nothing")
        XCTAssertEqual(inspector.hotkeyField.stringValue, "")
        try recordKey("k", code: 40)
        await assertEventually { self.inspector.hotkeyField.stringValue == "K" }
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .on)
        inspector.wallClockCheck.performClick(nil)
        await assertEventually {
            self.settings(self.second)?["triggers"]?["wall_clock"]?["enabled"] == .bool(true)
        }
        XCTAssertEqual(
            settings(second)?["triggers"]?["hotkey"], KeyChord("k").hotkeyJSON, "the other triggers are kept")
        inspector.fadeOthersCheck.performClick(nil)
        await assertEventually { self.settings(self.second)?["fade_and_stop_others"]?["enabled"] == .bool(true) }
        inspector.secondTriggerPopup.selectItem(at: 2)
        _ = inspector.secondTriggerPopup.target?.perform(
            inspector.secondTriggerPopup.action, with: inspector.secondTriggerPopup)
        await assertEventually { self.settings(self.second)?["second_trigger"] == .string("stop") }
        XCTAssertEqual(store.model?.cue(wait)?.raw["second_trigger"], .string("nothing"), "no cue was changed")
        await wc.editor.undo()
        await assertEventually { self.settings(self.second)?["second_trigger"] == .string("nothing") }
        await assertEventually { self.inspector.secondTriggerPopup.indexOfSelectedItem == 0 }
    }

    /// Flow: a time typed on a cart's Triggers tab is stored on the cart; one that is no time is refused in the
    /// message line and the field goes back.
    func testACartsTimeOfDayIsTypedAndARefusalIsShown() async throws {
        let cart = try await addCart()
        try inspectTriggers(of: cart)
        let field = inspector.wallClockField
        func type(_ text: String) throws {
            XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
            if field.currentEditor() == nil { field.selectText(nil) }
            let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
            editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
        }
        try type("10:30")
        await assertEventually { self.settings(cart)?["triggers"]?["wall_clock"]?["minutes"] == .int(10) }
        try type("99:99:99")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.invalid.wallClock"))
        XCTAssertEqual(field.stringValue, "00:10:30")
    }

    /// Flow: Main on screen, K (the second list's key) pressed, held and let go: its cue runs once, Main stays
    /// on screen with GO on it, one down and one up reach the engine.
    func testAListsKeyStartsItWhileTheShownListAndGoStay() async throws {
        try await giveSecondTheKeyK()
        let before = await hotkeyMessages()
        XCTAssertNil(app.handleKeyDown(try event("k", code: 40)), "taken")
        XCTAssertNil(app.handleKeyDown(try event("k", code: 40, repeats: true)), "a repeat too, and dropped")
        app.handleKeyUp(try event("k", code: 40, type: .keyUp))
        await assertEventually { await self.hotkeyMessages() == before + 2 }
        try await real.advance(seconds: 0.05)
        await assertEventually { self.running(self.wait) }
        XCTAssertEqual(wc.cueList.listID, list, "the list on screen stays")
        XCTAssertEqual(store.goList, list)
        XCTAssertFalse(wc.masthead.standbyField.stringValue.contains("Second"))
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        try await real.advance(seconds: 0.05)
        await assertEventually("Space fired the list on screen") { self.store.played.contains(self.intro) }
    }

    /// Flow: Space, Audition GO, K (the second list's key) and Esc pressed before any is sent: Esc calls all off; K pressed
    /// again after it starts the list.
    func testEscCallsOffAListsKeyPressedJustBeforeItAndNotTheNext() async throws {
        try await giveSecondTheKeyK()
        let before = await hotkeyMessages()
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        app.perform(.auditionGo)
        XCTAssertNil(app.handleKeyDown(try event("k", code: 40)))
        _ = app.handleKeyDown(try event("\u{1B}", code: 53))
        app.handleKeyUp(try event("k", code: 40, type: .keyUp))
        await assertEventually("the key let go") { await self.hotkeyMessages() == before + 1 }
        try await real.advance(seconds: 0.05)
        await settle()
        XCTAssertFalse(running(wait))
        XCTAssertFalse(store.played.contains(intro))
        XCTAssertFalse(store.anyActive(), "nor the audition")
        XCTAssertNil(app.handleKeyDown(try event("k", code: 40)))
        await assertEventually("the list starts") {
            try? await self.real.advance(seconds: 0.05)
            return self.running(self.wait)
        }
    }

    /// Flow: the key typed in a text field, with a question up and while a hotkey waits: no list starts.
    func testAListsKeyIsLeftToTypingQuestionsAndKeyCapture() async throws {
        try await giveSecondTheKeyK()
        let before = await hotkeyMessages()
        let press = try event("k", code: 40)
        app.isModalUp = { true }
        XCTAssertTrue(app.handleKeyDown(press) === press, "a question has the keys")
        app.isModalUp = { false }
        wc.cueList.selectAsUser([intro])
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(inspector.nameField))
        if inspector.nameField.currentEditor() == nil { inspector.nameField.selectText(nil) }
        XCTAssertTrue(app.handleKeyDown(press) === press, "typed")
        _ = wc.window?.makeFirstResponder(nil)
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        inspector.hotkeyField.beginCapture()
        XCTAssertTrue(app.handleKeyDown(press) === press, "recorded")
        _ = wc.window?.makeFirstResponder(nil)
        await settle()
        let after = await hotkeyMessages()
        XCTAssertEqual(after, before)
        XCTAssertFalse(running(wait))
    }

    /// Flow: the box Armed cleared on the list's Basics: the inspector and the sidebar row say so, its key
    /// starts nothing, and GO on the list still runs its cue.
    func testADisarmedListSaysSoAndItsKeyStartsNothing() async throws {
        try await giveSecondTheKeyK()
        wc.sidebar.onSelectList?(second)
        wc.sidebar.onChooseList?(second)
        let view = inspector.cueListView
        view.armedCheck.performClick(nil)
        await assertEventually { self.settings(self.second)?["armed"] == .bool(false) }
        await assertEventually { !view.disarmedLabel.isHidden && view.armedCheck.state == .off }
        XCTAssertEqual(view.disarmedLabel.stringValue, loc("inspector.cueList.disarmed"))
        let row = try XCTUnwrap(wc.sidebar.lists.firstIndex { $0.id == second })
        let cell = try XCTUnwrap(
            wc.sidebar.tableView(wc.sidebar.listTable, viewFor: nil, row: row) as? CueListNameCell)
        XCTAssertEqual(cell.name.toolTip, String(format: loc("sidebar.list.disarmed"), "Second"))
        XCTAssertEqual(cell.name.alphaValue, 0.5, "as a disarmed cue's words")
        XCTAssertEqual(sidebarRow(second)?.pattern, .disarmed, "and its lines over the row")
        XCTAssertNil(sidebarRow(list)?.pattern)
        XCTAssertNil(app.handleKeyDown(try event("k", code: 40)))
        try await real.advance(seconds: 0.1)
        XCTAssertFalse(running(wait), "its trigger starts nothing")
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        try await real.advance(seconds: 0.05)
        await assertEventually("GO works") { self.running(self.wait) }
    }

    /// The sidebar's row of a list as it is drawn.
    private func sidebarRow(_ id: ModelID) -> CueRowView? {
        guard let row = wc.sidebar.lists.firstIndex(where: { $0.id == id }) else { return nil }
        return wc.sidebar.listTable.rowView(atRow: row, makeIfNecessary: true) as? CueRowView
    }

    /// Flow: GO on another list with a long name, Show Mode, the least window: the number and the whole name of
    /// the cue GO fires are read, the list's name is cut in its middle and whole in the tooltip; also with the
    /// sidebar taking its room.
    func testInShowModeAtTheLeastWindowTheCueIsReadBeforeItsListsName() async throws {
        let later = try await takeGoToSecond()
        let long = "Interval music for the foyer and both bars"
        for command in [
            Command.renameCueList(id: second, name: long), .setNumber(later, "12"),
            .setProperty(later, .name("Interval playlist")),
        ] {
            guard case .success = await store.send(command: command) else { return XCTFail("names") }
        }
        let window = try XCTUnwrap(wc.window)
        wc.setShowMode(true)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: false)
        let field = wc.masthead.standbyField
        var heights: [CGFloat] = []
        var sizes: [CGFloat] = []
        for sidebar in [false, true] {
            wc.setVisible(.sidebar, sidebar)
            window.layoutIfNeeded()
            await assertEventually { field.stringValue.hasSuffix(": 12 \u{00B7} Interval playlist") }
            window.layoutIfNeeded()
            XCTAssertTrue(field.stringValue.contains("\u{2026}"), field.stringValue)
            let font = try XCTUnwrap(field.font)
            let wide = (field.stringValue as NSString).size(withAttributes: [.font: font]).width
            XCTAssertLessThanOrEqual(wide, field.bounds.width - 2 * StandbyField.inset.width, field.stringValue)
            sizes.append(font.pointSize)
            heights.append(field.frame.height)
        }
        XCTAssertGreaterThan(sizes[0], sizes[1], "set smaller where cutting the list's name is not enough")
        XCTAssertGreaterThanOrEqual(sizes[1], MastheadMetrics.editStandbyFont)
        XCTAssertEqual(heights[0], heights[1], accuracy: 0.5, "the box keeps its height")
        XCTAssertEqual(field.toolTip, String(format: loc("go.elsewhere"), long))
    }

    /// Flow: while GO is on the second list the playhead's pointer of the list on screen is faint and the second
    /// list's row in the sidebar has the pointer; Main picked again, both are as before.
    func testTheListGoIsOnIsMarkedInTheSidebarAndTheShownPlayheadStepsBack() async throws {
        wc.setVisible(.sidebar, true)
        _ = try await takeGoToSecond()
        wc.window?.layoutIfNeeded()
        func shownHead() throws -> CueRowView {
            let node = try XCTUnwrap(store.playheads[list].flatMap { wc.cueList.node($0) })
            let row = wc.cueList.outlineView.row(forItem: node)
            return try XCTUnwrap(wc.cueList.outlineView.rowView(atRow: row, makeIfNecessary: true) as? CueRowView)
        }
        await assertEventually { self.sidebarRow(self.second)?.isPlayhead == true }
        XCTAssertEqual(sidebarRow(list)?.isPlayhead, false)
        var head = try shownHead()
        XCTAssertTrue(head.isPlayhead && head.isAside)
        wc.sidebar.onChooseList?(list)
        XCTAssertEqual(store.goList, list)
        await assertEventually { self.sidebarRow(self.second)?.isPlayhead == false }
        head = try shownHead()
        XCTAssertTrue(head.isPlayhead && !head.isAside)
    }

    private func addCart() async throws -> ModelID {
        let cart = ModelID(UUID().uuidString.lowercased())
        guard
            case .success = await store.send(
                command: .addCart(id: cart, name: "Spots", index: 2, grid: CartGrid(rows: 2, columns: 2)))
        else { throw TestEngineError.refused("a cart") }
        await assertEventually { self.store.model?.isList(cart) == true }
        return cart
    }

    /// Flow: a cart's Triggers tab speaks of the cart, a list's as before. Its release box is off, saying why,
    /// until a note-on trigger or a hotkey is set, as a list's: the engine takes both releases for a cart.
    func testACartsTriggersSpeakOfTheCartAndItsReleaseBoxFollowsWhatCanBeLetGo() async throws {
        let cart = try await addCart()
        for (id, own) in [(cart, ".cart"), (second, "")] {
            try inspectTriggers(of: id)
            XCTAssertEqual(inspector.othersHeading.stringValue, loc("inspector.others.heading\(own)"))
            XCTAssertEqual(inspector.duckCheck.title, loc("inspector.duckOthers\(own)"))
            XCTAssertEqual(
                inspector.fadeOthersScopePopup.itemTitles,
                ["peers", "list", "all"].map { loc("inspector.fadeOthers.\($0)\(own)") })
            XCTAssertFalse(inspector.onReleaseCheck.isEnabled, "nothing to let go of")
            XCTAssertEqual(inspector.onReleaseCheck.toolTip, loc("inspector.onRelease.off"))
        }
        try inspectTriggers(of: cart)
        inspector.midiTrigger.check.performClick(nil)
        await assertEventually("a note-on trigger's note") { self.inspector.onReleaseCheck.isEnabled }
        XCTAssertNil(inspector.onReleaseCheck.toolTip)
        inspector.midiTrigger.check.performClick(nil)
        await assertEventually { !self.inspector.onReleaseCheck.isEnabled }
        try recordKey("k", code: 40)
        await assertEventually("a hotkey") { self.inspector.onReleaseCheck.isEnabled }
        inspector.hotkeyEnableCheck.performClick(nil)
        await assertEventually("the key kept but switched off") { !self.inspector.onReleaseCheck.isEnabled }
        inspector.hotkeyEnableCheck.performClick(nil)
        await assertEventually { self.inspector.onReleaseCheck.isEnabled }
        inspector.onReleaseCheck.performClick(nil)
        await assertEventually { self.settings(cart)?["second_trigger_on_release"] == .bool(true) }
    }

    /// Flow: a cart's Triggers tab in an inspector lower than its rows: a scroller says that there is more and
    /// the last row can be scrolled to; in a high one there is none.
    func testACartsTriggersCutAtTheFootShowAScroller() async throws {
        let cart = try await addCart()
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: false)
        try inspectTriggers(of: cart)
        let page = try XCTUnwrap(inspector.triggersPage)
        let scroller = try XCTUnwrap(page.verticalScroller)
        func setInspector(_ height: CGFloat) {
            let split = wc.verticalSplit
            split.setPosition(split.bounds.height - height, ofDividerAt: 0)
            for _ in 0..<2 {
                window.layoutIfNeeded()
                window.displayIfNeeded()
            }
        }
        setInspector(WorkspaceWindowController.minInspectorHeight)
        let shown = page.contentView
        XCTAssertGreaterThan(page.documentView?.frame.height ?? 0, shown.bounds.height + 1)
        XCTAssertFalse(scroller.isHidden, "there is more below")
        let last = inspector.onReleaseCheck
        last.scrollToVisible(last.bounds)
        XCTAssertTrue(shown.bounds.insetBy(dx: -1, dy: -1).contains(shown.convert(last.bounds, from: last)))
        window.setContentSize(NSSize(width: 1200, height: 900))
        setInspector(420)
        XCTAssertTrue(scroller.isHidden, "everything shows")
        XCTAssertEqual(page.documentView?.frame.height ?? 0, page.contentView.bounds.height, accuracy: 1)
    }

    /// Flow: a key one has is refused to the other, both ways round, and to the key map; each says whose it is.
    func testKeysClashBetweenListsCuesAndTheKeyMapBothWays() async throws {
        try await giveSecondTheKeyK()
        wc.cueList.selectAsUser([intro])
        XCTAssertFalse(inspector.record(KeyChord("k")), "a list's key for a cue")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.hotkey.otherList"))
        XCTAssertTrue(inspector.record(KeyChord("j")))
        await assertEventually { self.store.model?.cueHotkeys.contains { $0.cue == self.intro } == true }
        try inspectTriggers(of: second)
        XCTAssertFalse(inspector.record(KeyChord("j")), "a cue's key for a list")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.hotkey.otherCue"))
        XCTAssertFalse(inspector.record(KeyChord(" ")), "the key map's for a list")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.hotkey.transport"))
        try inspectTriggers(of: list)
        XCTAssertFalse(inspector.record(KeyChord("k")), "another list's")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.hotkey.otherList"))
        let model = WorkspaceSettingsModel(store: store)
        let taken = await model.assignKey(.pauseAll, KeyChord("k"))
        XCTAssertFalse(taken, "a list's key for the key map")
        XCTAssertEqual(model.keyRefusal?.text, String(format: loc("settings.keys.refused.list"), "Second"))
    }

    /// GO taken to the second list by a GoTo cue in the list on screen, and the cue GO then fires there.
    private func takeGoToSecond() async throws -> ModelID {
        // The target is not the cue already standing by there: the engine reports a playhead that moves.
        let later = ModelID(UUID().uuidString.lowercased())
        var cue = try XCTUnwrap(NewCueKind.wait.cueJSON(id: later, patch: nil))
        cue["kind"]?.set("duration", .double(600))
        guard case .success = await store.send(command: .addCue(cue, list: second, parent: nil, index: 1)) else {
            throw TestEngineError.refused("a second cue")
        }
        let made = await wc.editor.add(.goto)
        let goto = try XCTUnwrap(made)
        await assertEventually { self.wc.cueList.node(goto) != nil }
        guard case .success = await store.send(command: .setProperty(goto, .target(later))) else {
            throw TestEngineError.refused("a target")
        }
        wc.cueList.selectAsUser([goto])
        await assertEventually { self.store.engineHeads[self.list] == goto }
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        try await real.advance(seconds: 0.05)
        await assertEventually("the engine says GO is on Second") { self.store.activeList == self.second }
        await assertEventually { self.store.goList == self.second }
        return later
    }

    /// Flow: a GoTo cue in the list on screen aims at the second list's cue: GO moves there with the playhead,
    /// Main stays on screen and the GO area names the other list and its cue; Space fires that one; the
    /// sidebar's click on Main brings GO back.
    func testAfterAGoToToAnotherListTheGoAreaNamesItAndSpaceFiresIt() async throws {
        let later = try await takeGoToSecond()
        XCTAssertEqual(wc.cueList.listID, list, "the list on screen stays")
        XCTAssertTrue(wc.masthead.standbyField.stringValue.contains("Second"), "the GO area names the list")
        XCTAssertEqual(wc.masthead.cueID, later, "and shows the cue GO starts")
        wc.setVisible(.masthead, false)
        XCTAssertFalse(wc.footer.goListLabel.isHidden, "with the GO area away the footer says it")
        wc.setVisible(.masthead, true)
        XCTAssertTrue(wc.footer.goListLabel.isHidden)
        app.handleKeyUp(try event(" ", code: 49, type: .keyUp))
        // Past the double-GO protection, if the show has any.
        try await real.advance(seconds: 2)
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        try await real.advance(seconds: 0.05)
        await assertEventually { self.running(later) }
        wc.sidebar.onChooseList?(list)
        XCTAssertEqual(store.goList, list)
        XCTAssertFalse(wc.masthead.standbyField.stringValue.contains("Second"))
    }

    /// Flow: a list picked in the sidebar just after a GO on the one before: the GO's late echo does not take
    /// GO back, and Space fires the list picked.
    func testAListPickedRightAfterAGoKeepsGo() async throws {
        // In one turn, so the GO is still in the app's own line as the list is picked.
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        app.handleKeyUp(try event(" ", code: 49, type: .keyUp))
        XCTAssertTrue(store.isAwaitingTransport, "counted as it is pressed")
        wc.sidebar.onSelectList?(second)
        await assertEventually { !self.store.isAwaitingTransport }
        try await real.advance(seconds: 0.05)
        await assertEventually { self.store.activeList == self.list && self.store.played.contains(self.intro) }
        XCTAssertEqual(store.goList, second)
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        try await real.advance(seconds: 0.05)
        await assertEventually { self.running(self.wait) }
    }

    /// Flow: with a list's Triggers tab up and a box of it focused, Space is GO and Escape panics.
    func testSpaceAndEscapeWorkWithTheListsTriggersTabUp() async throws {
        try inspectTriggers(of: second)
        _ = wc.window?.makeFirstResponder(inspector.hotkeyEnableCheck)
        XCTAssertNil(app.handleKeyDown(try event(" ", code: 49)))
        try await real.advance(seconds: 0.05)
        await assertEventually { self.running(self.wait) }
        XCTAssertFalse(inspector.cueListView.isHidden, "the list stays in the inspector as its playhead moves")
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .off, "Space did not press the box")
        _ = app.handleKeyDown(try event("\u{1b}", code: 53))
        await assertEventually {
            try? await self.real.advance(seconds: 0.1)
            return !self.store.anyActive()
        }
    }

    /// Flow: notes typed on the list's Basics are kept with the list, and typing a list's key there types it.
    func testAListsNotesAreTypedAndKept() async throws {
        wc.sidebar.onSelectList?(second)
        wc.sidebar.onChooseList?(second)
        let notes = inspector.cueListView.notesView
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(notes))
        notes.insertText("House to half", replacementRange: notes.selectedRange())
        _ = wc.window?.makeFirstResponder(nil)
        await assertEventually { self.settings(self.second)?["notes"] == .string("House to half") }
        XCTAssertEqual(notes.string, "House to half")
        XCTAssertNotEqual(store.model?.cue(wait)?.raw["notes"], .string("House to half"))
    }

    /// Show Mode locks a list's triggers as a cue's.
    func testShowModeLocksTheListsTriggers() async throws {
        try await giveSecondTheKeyK()
        try inspectTriggers(of: second)
        inspector.isLocked = true
        for c in [
            inspector.hotkeyField, inspector.hotkeyClear, inspector.hotkeyEnableCheck, inspector.wallClockCheck,
            inspector.secondTriggerPopup, inspector.onReleaseCheck, inspector.cueListView.armedCheck,
        ] as [NSControl] {
            XCTAssertFalse(c.isEnabled)
        }
        XCTAssertFalse(inspector.record(KeyChord("g")))
        inspector.isLocked = false
        XCTAssertTrue(inspector.hotkeyClear.isEnabled)
    }
}
