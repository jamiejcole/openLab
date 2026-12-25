// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// (TRG-01): the key-map commands encode as the engine's golden fixtures, and the
/// snapshot's `settings.hotkeys` (format v5, with the selected-cue keys) decodes.
final class WorkspaceKeyMapTests: XCTestCase {
    private func key(_ name: String) -> JSONValue {
        .object([
            "key": .string(name),
            "modifiers": .object([
                "shift": .bool(false), "control": .bool(false), "alt": .bool(false), "command": .bool(false),
            ]),
        ])
    }

    func testOneKeyEncodesAsTheFixture() throws {
        let command = Command.setWorkspaceKey(.pauseAll, key("f1"))
        let encoded = JSONValue.parse(try command.json.text())
        let fixture = try Fixtures.json("client", "command_set_workspace_setting_hotkey")["command"]
        XCTAssertEqual(encoded, fixture ?? .null)
        // A clear is an explicit null.
        let clear = Command.setWorkspaceKey(.loadSelected, nil).json
        XCTAssertEqual(clear["setting"]?["value"], .null)
        XCTAssertEqual(clear["setting"]?["key"]?.stringValue, "load_selected")
    }

    func testTheWholeMapEncodesAsTheFixture() throws {
        let fixture = try Fixtures.json("client", "command_set_workspace_setting_hotkeys")["command"]
        let map = try XCTUnwrap(fixture?["setting"]?["value"])
        let encoded = JSONValue.parse(try Command.setKeyMap(map).json.text())
        XCTAssertEqual(encoded, fixture ?? .null)
        // The fixture carries every key the Swift side names, and no other.
        guard case .object(let fields) = map else { return XCTFail("not an object") }
        XCTAssertEqual(Set(fields.keys), Set(WorkspaceKey.allCases.map(\.rawValue)))
    }

    func testTheSnapshotDecodesTheSelectedCueKeys() throws {
        guard case .welcome(_, let snap, _) = try ServerMessage.decode(try Fixtures.text("server", "welcome")) else {
            return XCTFail("welcome")
        }
        let ws = snap.workspace
        XCTAssertEqual(ws.hotkey(.go)?["key"]?.stringValue, "space")
        XCTAssertEqual(ws.hotkey(.loadSelected)?["key"]?.stringValue, "l")
        XCTAssertEqual(ws.hotkey(.pauseResumeSelected)?["key"]?.stringValue, "p")
        XCTAssertNil(ws.settings["hotkeys"]?["playhead_next"], "v6: no Next / Previous Cue key")
        XCTAssertNil(ws.settings["hotkeys"]?["playhead_previous"])
    }

    func testAMapWithoutTheKeyReadsAsNone() {
        let ws = WorkspaceModel(
            id: ModelID("00000000-0000-0000-0000-000000000001"), name: "Old",
            settings: .object(["hotkeys": .object(["go": key("space")])]), patches: [], networkPatches: [],
            cueLists: [])
        XCTAssertEqual(ws.hotkey(.go)?["key"]?.stringValue, "space")
        XCTAssertNil(ws.hotkey(.resumeAll))
        let none = WorkspaceModel(
            id: ModelID("00000000-0000-0000-0000-000000000001"), name: "Old", settings: .null, patches: [],
            networkPatches: [], cueLists: [])
        XCTAssertNil(none.hotkey(.go))
    }
}

/// The Keys page of the workspace settings (TRG-01, TRG-07), on the demo show and the real engine:
/// a key is typed into an action's field as the operator types it, and the page shows what the
/// engine then holds.
@MainActor
final class KeyMapPageTests: XCTestCase {
    private var rig: Rig!
    private var sc: WorkspaceSettingsWindowController!

    override func setUp() async throws {
        rig = try await Rig.open("Demo")
        sc = WorkspaceSettingsWindowController(store: rig.store)
        await sc.present().value
        sc.tabs.selectTabViewItem(withIdentifier: "keys")
    }

    override func tearDown() async throws {
        sc?.close()
        rig?.client.stop()
        (sc, rig) = (nil, nil)
    }

    private func key(_ chars: String, code: UInt16 = 0, _ flags: NSEvent.ModifierFlags = []) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
    }

    /// Clicks `key`'s field and presses the chord, as the operator does.
    private func type(
        _ chars: String, code: UInt16 = 0, _ flags: NSEvent.ModifierFlags = [], into action: WorkspaceKey
    ) throws {
        let field = try XCTUnwrap(sc.keyFields[action])
        field.mouseDown(
            with: try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
                    context: nil,
                    eventNumber: 0, clickCount: 1, pressure: 1)))
        XCTAssertTrue(sc.window?.firstResponder === field, "the field waits for a key")
        XCTAssertEqual(field.placeholderString, loc("settings.keys.press"))
        field.keyDown(with: try key(chars, code: code, flags))
    }

    private func reason(_ key: WorkspaceKey) -> String? {
        guard let label = sc.keyReasons[key], !label.isHidden else { return nil }
        return label.stringValue
    }

    private func stored(_ key: WorkspaceKey) -> String? { rig.store.model?.hotkey(key)?["key"]?.stringValue }

    /// A refused key's reason goes when its field is left with no key pressed (Esc too) and when the next
    /// key edit (a key or a clear, on any row) is accepted; a key refused again says so again.
    func testARefusedKeysReasonGoesWhenItsFieldIsLeftOrTheNextEditIsAccepted() async throws {
        func refuse() async throws {
            try type("\u{F700}", code: 126, into: .editName)  // Up
            await assertEventually("refused") { self.reason(.editName) != nil }
        }
        try await refuse()
        try type("g", code: 5, into: .editNotes)
        await assertEventually { self.stored(.editNotes) == "g" }
        await assertEventually("another row's accepted key ends it") { self.reason(.editName) == nil }
        try await refuse()
        sc.keyClearButtons[.editNotes]?.performClick(nil)
        await assertEventually { self.stored(.editNotes) == nil }
        await assertEventually("another row's accepted clear ends it") { self.reason(.editName) == nil }
        try await refuse()
        try type("\u{1b}", code: 53, into: .editName)
        await assertEventually { self.reason(.editName) == nil }
    }

    /// Clear pressed while that row's Capture waits, then the wait dropped (another row's Capture): the
    /// field shows what the workspace has, which is no key, and its Clear is off.
    func testClearWhileCaptureWaitsThenTheWaitDroppedShowsNoKey() async throws {
        let field = try XCTUnwrap(sc.keyFields[.editNotes])
        sc.keyCaptureButtons[.editNotes]?.performClick(nil)
        XCTAssertTrue(sc.window?.firstResponder === field)
        sc.keyClearButtons[.editNotes]?.performClick(nil)
        await assertEventually { self.stored(.editNotes) == nil }
        sc.keyCaptureButtons[.editName]?.performClick(nil)
        XCTAssertTrue(sc.window?.firstResponder !== field)
        await settle()
        XCTAssertEqual(field.stringValue, "", "the field shows the key the workspace has: none")
        XCTAssertEqual(sc.keyClearButtons[.editNotes]?.isEnabled, false)
    }

    /// The same when the wait ends because the settings page changed.
    func testClearWhileCaptureWaitsThenThePageChangedShowsNoKey() async throws {
        let field = try XCTUnwrap(sc.keyFields[.editNotes])
        sc.keyCaptureButtons[.editNotes]?.performClick(nil)
        sc.keyClearButtons[.editNotes]?.performClick(nil)
        await assertEventually { self.stored(.editNotes) == nil }
        sc.tabs.selectTabViewItem(withIdentifier: "general")
        sc.tabs.selectTabViewItem(withIdentifier: "keys")
        await settle()
        XCTAssertEqual(field.stringValue, "")
        XCTAssertEqual(sc.keyClearButtons[.editNotes]?.isEnabled, false)
    }

    /// A waiting Capture shows it on the button, and the wait ends with the page or with the window
    /// losing focus; the key the row had stays.
    func testACaptureWaitShowsOnItsButtonAndEndsWithThePageOrFocus() async throws {
        let button = try XCTUnwrap(sc.keyCaptureButtons[.editNotes])
        let other = try XCTUnwrap(sc.keyCaptureButtons[.editName])
        let field = try XCTUnwrap(sc.keyFields[.editNotes])
        XCTAssertEqual(button.state, .off)
        let clear = try XCTUnwrap(sc.keyClearButtons[.editNotes])
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let clearAt = clear.frame
        button.performClick(nil)
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(clear.frame, clearAt, "nothing in the row moves")
        XCTAssertEqual(button.state, .on, "the waiting row's button is pushed in")
        XCTAssertEqual(button.title, loc("settings.keys.waiting"), "and says so")
        XCTAssertEqual(other.title, loc("settings.keys.capture"))
        XCTAssertEqual(other.state, .off, "no other row's is")
        sc.tabs.selectTabViewItem(withIdentifier: "general")
        XCTAssertTrue(sc.window?.firstResponder !== field, "a change of page ends the wait")
        XCTAssertEqual(button.state, .off)
        XCTAssertEqual(button.title, loc("settings.keys.capture"))
        sc.tabs.selectTabViewItem(withIdentifier: "keys")
        button.performClick(nil)
        XCTAssertEqual(button.state, .on)
        sc.windowDidResignKey(Notification(name: NSWindow.didResignKeyNotification))
        XCTAssertTrue(sc.window?.firstResponder !== field, "the window losing focus ends the wait")
        XCTAssertEqual(button.state, .off)
        XCTAssertEqual(field.stringValue, "O")
    }

    /// The longest key name (Control-Option-Shift-Command and Space) is drawn whole in its field.
    func testAKeyWithEveryModifierAndSpaceIsReadableInItsField() async throws {
        let chord = KeyChord(" ", [.control, .option, .shift, .command])
        let ok = await sc.model.assignKey(.go, chord)
        XCTAssertTrue(ok)
        await assertEventually { self.sc.keyFields[.go]?.stringValue == chord.keyMapDisplay }
        for size in [sc.window?.frame.size, sc.window?.contentMinSize] {
            if let size { sc.window?.setContentSize(size) }
            sc.window?.contentView?.layoutSubtreeIfNeeded()
            let field = try XCTUnwrap(sc.keyFields[.go])
            let needed = try XCTUnwrap(field.cell).cellSize(forBounds: NSRect(x: 0, y: 0, width: 1000, height: 30))
                .width
            XCTAssertLessThanOrEqual(needed, field.bounds.width, "\(chord.keyMapDisplay) is cut in its field")
        }
    }

    /// Every action's name is one line in the least window, its cross level with its row.
    func testEveryActionNameFitsOneLineInTheLeastWindow() throws {
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        window.contentView?.layoutSubtreeIfNeeded()
        for action in WorkspaceKey.allCases {
            let words = try XCTUnwrap(sc.keyReasons[action]?.superview as? NSStackView)
            let name = try XCTUnwrap(words.arrangedSubviews.first as? NSTextField)
            let oneLine = try XCTUnwrap(name.cell).cellSize(forBounds: NSRect(x: 0, y: 0, width: 1000, height: 100))
            XCTAssertLessThanOrEqual(name.frame.height, oneLine.height + 1, "\(name.stringValue) wraps")
            let clear = try XCTUnwrap(sc.keyClearButtons[action])
            let capture = try XCTUnwrap(sc.keyCaptureButtons[action])
            XCTAssertEqual(clear.frame.midY, capture.frame.midY, accuracy: 2, "the cross is level with its row")
        }
    }

    /// Capture: pressing an action's Capture button makes its field wait for a key (a plain Tab is a key
    /// too); the key pressed is the action's key and the field stops waiting.
    func testCaptureThenAKeySetsThatActionsKey() async throws {
        let capture = try XCTUnwrap(sc.keyCaptureButtons[.editNotes])
        XCTAssertEqual(capture.title, loc("settings.keys.capture"))
        capture.performClick(nil)
        let field = try XCTUnwrap(sc.keyFields[.editNotes])
        XCTAssertTrue(sc.window?.firstResponder === field, "the field waits for a key")
        XCTAssertEqual(field.placeholderString, loc("settings.keys.press"))
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let prompt = try XCTUnwrap(field.cell).cellSize(forBounds: NSRect(x: 0, y: 0, width: 1000, height: 30))
        XCTAssertLessThanOrEqual(prompt.width, field.frame.width, "the prompt is cut")
        field.keyDown(with: try key("\t", code: 48))
        await assertEventually("Tab is a key here") { self.stored(.editNotes) == "tab" }
        XCTAssertTrue(sc.window?.firstResponder !== field, "the field stopped waiting")
        capture.performClick(nil)
        field.keyDown(with: try key("g", code: 5))
        await assertEventually { self.stored(.editNotes) == "g" }
        await assertEventually { field.stringValue == "G" }
    }

    /// Esc while a field waits cancels the wait: the key it had stays, nothing reaches the engine.
    func testEscWhileCapturingKeepsTheKeyAndSendsNothing() async throws {
        let sent = rig.wire.commands.count
        sc.keyCaptureButtons[.editNotes]?.performClick(nil)
        let field = try XCTUnwrap(sc.keyFields[.editNotes])
        field.keyDown(with: try key("\u{1b}", code: 53))
        XCTAssertTrue(sc.window?.firstResponder !== field)
        await settle()
        await rig.sync()
        XCTAssertEqual(rig.wire.commands.count, sent)
        XCTAssertEqual(stored(.editNotes), "o")
        XCTAssertEqual(field.stringValue, "O", "the key it had comes back")
    }

    /// A clash through Capture is refused with its reason, as typing into the field is.
    func testCapturingAKeyAnotherActionHasIsRefused() async throws {
        sc.keyCaptureButtons[.editNotes]?.performClick(nil)
        try XCTUnwrap(sc.keyFields[.editNotes]).keyDown(with: try key("q", code: 12))
        let text = String(format: loc("settings.keys.refused.action"), loc("keymap.action.edit_name"))
        await assertEventually("refused") { self.reason(.editNotes) == text }
        XCTAssertEqual(stored(.editNotes), "o")
        XCTAssertEqual(stored(.editName), "q")
    }

    /// The clear button is a small cross beside Capture, named for what it does, and takes the key away.
    func testClearButtonRemovesTheKey() async throws {
        let clear = try XCTUnwrap(sc.keyClearButtons[.pauseResumeSelected])
        XCTAssertNotNil(clear.image)
        XCTAssertEqual(clear.imagePosition, .imageOnly)
        XCTAssertEqual(
            clear.accessibilityLabel(),
            String(format: loc("settings.keys.clearKey"), loc(WorkspaceKey.pauseResumeSelected.pageTitleKey)))
        XCTAssertEqual(stored(.pauseResumeSelected), "p")
        clear.performClick(nil)
        await assertEventually { self.rig.store.model?.hotkey(.pauseResumeSelected) == nil }
        await assertEventually { self.sc.keyFields[.pauseResumeSelected]?.stringValue == "" }
    }

    /// Every action QLab's key map lists that openLab has (load last selected, pause/resume selected,
    /// the edit keys, the target-type key, the audition keys and the rest: all of the engine's) has a row that
    /// can be given a key.
    func testEveryActionHasARowThatTakesAKey() async throws {
        let free = Array("1234567890abghijkmu")
        XCTAssertEqual(free.count, WorkspaceKey.listed.count)
        XCTAssertEqual(Set(WorkspaceKey.listed), Set(WorkspaceKey.allCases))
        for (action, ch) in zip(WorkspaceKey.listed, free) {
            let capture = try XCTUnwrap(sc.keyCaptureButtons[action], "\(action) has a Capture button")
            XCTAssertNotNil(sc.keyClearButtons[action])
            capture.performClick(nil)
            try XCTUnwrap(sc.keyFields[action]).keyDown(with: try key(String(ch), code: 0))
            await assertEventually("\(action) holds \(ch)") { self.stored(action) == String(ch) }
        }
    }

    /// Flow: Workspace Settings > Controls > Keyboard has no Stop All, Start Selected, Stop Selected or
    /// Reset Selected row, and Panic All and Hard Stop All are still there with their keys.
    func testFlowTheKeyboardPageHasNoRowsForTheRemovedActionsAndKeepsPanicAllAndHardStopAll() throws {
        var words: [String] = []
        func walk(_ view: NSView) {
            if let t = view as? NSTextField { words.append(t.stringValue) }
            if let b = view as? NSButton { words.append(b.title) }
            view.subviews.forEach(walk)
        }
        walk(try XCTUnwrap(sc.tabs.selectedTabViewItem?.view))
        for removed in [
            "menu.transport.stopAll", "menu.transport.startSelected", "menu.transport.stopSelected",
            "menu.transport.resetSelected",
        ] {
            XCTAssertFalse(words.contains(loc(removed)), "\(removed) has no row")
        }
        XCTAssertEqual(sc.keyFields.count, WorkspaceKey.listed.count)
        for line in [
            ("settings.keys.escOnce", "settings.keys.panicAll"), ("settings.keys.escTwice", "settings.keys.stopAll"),
        ] {
            XCTAssertTrue(words.contains(loc(line.0)), "\(line.0): \(words)")
            XCTAssertTrue(words.contains(loc(line.1)), "\(line.1)")
        }
    }

    /// At the window's least size, with a cue's long name in a refusal beside a wrapped action name,
    /// every field, button, name and the fixed Esc lines lie inside the pane; the reason keeps to two
    /// The settings window at the least size, with a cue whose hotkey is X and whose name is very long.
    private func leastSizeWithALongCueName() async throws -> NSWindow {
        let cue = try XCTUnwrap(rig.store.model?.cueLists.first?.cues.first)
        let long = String(repeating: "A very long cue name ", count: 20)
        guard case .success = await rig.store.send(command: .setProperty(cue.id, .name(long))),
            case .success = await rig.store.send(
                command: .setProperty(cue.id, .triggers(hotkey: KeyChord("x").hotkeyJSON, enabled: true)))
        else {
            XCTFail("setup")
            throw XCTSkip("setup")
        }
        await assertEventually { self.rig.store.model?.cueHotkeys.count == 1 }
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        return window
    }

    /// Every view of the Keys page, shown reasons included, lies inside the pane; a shown reason is
    /// drawn whole (the height its text needs at its width is the height it has).
    private func assertThePageFits(_ label: String, line: UInt = #line) throws {
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let pane = try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
        let columns = try XCTUnwrap(pane.subviews.first as? NSStackView)
        var views: [NSView] = columns.arrangedSubviews.flatMap { ($0 as? NSStackView)?.arrangedSubviews ?? [] }
        let shown = sc.keyReasons.values.filter { !$0.isHidden }
        views += Array(shown)
        for view in views {
            let frame = view.convert(view.bounds, to: pane)
            XCTAssertTrue(
                pane.bounds.contains(frame), "\(label): \(view) at \(frame) outside \(pane.bounds)", line: line)
        }
        for reason in shown {
            let cell = try XCTUnwrap(reason.cell)
            let needs = cell.cellSize(forBounds: NSRect(x: 0, y: 0, width: reason.frame.width, height: 10_000)).height
            XCTAssertLessThanOrEqual(
                needs, reason.frame.height + 1, "\(label): \"\(reason.stringValue)\" is cut", line: line)
        }
    }

    /// At the window's least size, a field waiting for a key stays one line high and every row lies
    /// inside the pane.
    func testAtTheLeastSizeEveryRowOfTheKeyMapIsInsideThePane() async throws {
        let window = try await leastSizeWithALongCueName()
        try type("x", code: 7, into: .pauseResumeSelected)
        await assertEventually { self.reason(.pauseResumeSelected) != nil }
        let field = try XCTUnwrap(sc.keyFields[.editNotes])
        let height = field.fittingSize.height
        XCTAssertTrue(window.makeFirstResponder(field))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(field.fittingSize.height, height, "the prompt does not wrap")
        try assertThePageFits("long cue name")
        let reason = try XCTUnwrap(sc.keyReasons[.pauseResumeSelected])
        XCTAssertTrue(
            reason.stringValue.hasSuffix("\u{2026}\u{201D}."), "the cue's name is shortened, the sentence kept")
        XCTAssertEqual(reason.toolTip, reason.stringValue)
    }

    /// At the least size, each fixed reason beside a field of either column is drawn whole: Up
    /// (reserved), Delete (no show-file name), another action's key (the longest action name), and a
    /// cue's hotkey (a very long cue name).
    func testAtTheLeastSizeEveryReasonIsReadableWholeInEitherColumn() async throws {
        _ = try await leastSizeWithALongCueName()
        let keys: [(String, UInt16, NSEvent.ModifierFlags)] = [
            (KeyChord.up, 126, []), ("\u{7F}", 51, []), ("p", 35, []), ("w", 13, []), ("x", 7, []),
        ]
        for action in [WorkspaceKey.pauseResumeSelected, .editPostWait] {
            for (chars, code, flags) in keys
            where !(action == .pauseResumeSelected && chars == "p")
                && !(action == .editPostWait && chars == "w")
            {
                let before = reason(action)
                try type(chars, code: code, flags, into: action)
                await assertEventually("a reason for \(chars) beside \(action)") {
                    self.reason(action) != nil && self.reason(action) != before
                }
                if chars == "\u{7F}" {
                    XCTAssertEqual(reason(action), loc("settings.keys.refused.unsupported"), "Delete has no name")
                }
                try assertThePageFits("\(action.rawValue) \(chars)")
            }
        }
        XCTAssertEqual(
            reason(.editPostWait),
            String(
                format: loc("settings.keys.refused.cue"),
                WorkspaceSettingsModel.shortened(
                    WarningRows.cueTitle(
                        try XCTUnwrap(rig.store.model?.cueLists.first?.cues.first),
                        name:
                            try XCTUnwrap(
                                rig.store.model.flatMap { m in m.cueLists.first?.cues.first.map { m.listName($0) } }))))
        )
    }

    /// Widened, the Keys tab fills the window right of the category list as the General tab does,
    /// its columns from the left. Controls has more than one page, so its page bar takes the top of
    /// that area and the Keys page the rest.
    func testAtALargeSizeTheKeysTabFillsTheWindowLikeTheGeneralTab() throws {
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(NSSize(width: 1000, height: 800))
        sc.tabs.selectTabViewItem(withIdentifier: "general")
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(sc.pageBar.isHidden, "General has one page")
        // In window coordinates, y up.
        let general = sc.tabs.convert(sc.tabs.bounds, to: nil)
        sc.tabs.selectTabViewItem(withIdentifier: "keys")
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertFalse(sc.pageBar.isHidden, "Controls' pages are chosen above the page")
        let keys = sc.tabs.convert(sc.tabs.bounds, to: nil)
        let bar = sc.pageBar.convert(sc.pageBar.bounds, to: nil)
        XCTAssertEqual(keys.minX, general.minX, "the tab view keeps its left edge")
        XCTAssertEqual(keys.width, general.width, "and its width")
        XCTAssertEqual(keys.minY, general.minY, accuracy: 0.5, "and its bottom")
        XCTAssertEqual(bar.maxY, general.maxY, accuracy: 0.5, "the page bar is at the General page's top")
        XCTAssertEqual(bar.minY, keys.maxY + 8, accuracy: 0.5, "the Keys page right under it")
        let list = try XCTUnwrap(sc.categoryTable.enclosingScrollView)
        let listInWindow = list.convert(list.bounds, to: nil)
        let pageInWindow = sc.tabs.convert(sc.tabs.bounds, to: nil)
        XCTAssertEqual(pageInWindow.minX, listInWindow.maxX + 8, accuracy: 0.5, "it starts beside the category list")
        XCTAssertEqual(pageInWindow.maxX, 1000 - 12, accuracy: 0.5, "and reaches the window's right margin")
        let pane = try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
        let columns = try XCTUnwrap(pane.subviews.first)
        XCTAssertEqual(columns.frame.minX, 16, accuracy: 0.5, "the columns start at the left edge")
        XCTAssertEqual(columns.frame.maxX, pane.bounds.width - 16, accuracy: 0.5, "and reach the right")
    }

    /// The engine cannot be reached: the key is not taken, and the field says why.
    func testAKeyTheEngineCannotTakeSaysWhyBesideTheField() async throws {
        let offline = try Rig.offline()
        let page = WorkspaceSettingsWindowController(store: offline.store)
        addTeardownBlock { @MainActor in page.close() }
        XCTAssertEqual(page.keyFields[.editNotes]?.stringValue, "O")
        page.keyFields[.editNotes]?.keyDown(with: try key("g", code: 5))
        await assertEventually("the reason is shown") { page.keyReasons[.editNotes]?.isHidden == false }
        XCTAssertEqual(page.keyReasons[.editNotes]?.stringValue, loc("error.common.notConnected"))
        XCTAssertEqual(page.keyFields[.editNotes]?.stringValue, "O")
    }
}
