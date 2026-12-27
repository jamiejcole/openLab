// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// AUD-07, AUD-21, WS-07, PB-03, PB-11: the workspace settings window (the footer gear, File >
/// Workspace Settings) with its output patch table, the patch editor and the panic fade, all through
/// the store against the real engine. Its one device is the virtual one (2 outputs); losing it stands
/// for an unplugged interface. Patch mappings are the engine's own settings, so each test has an
/// engine of its own.
@MainActor
final class WorkspaceSettingsTests: XCTestCase {
    private let patch = ModelID("00000000-0000-0000-0000-000000000001")
    private let device = "openLab Virtual Output"
    var engine: TestEngine!
    /// Windows a test's helper made, kept until it ends.
    var owners: [AnyObject] = []

    override func setUp() async throws {
        engine = try await TestEngine.start()
    }

    override func tearDown() async throws {
        owners = []
        engine?.stop()
    }

    /// The settings window of the demo show (or the show `edit` makes of it), read from the engine.
    private func open(edit: ((URL) throws -> Void)? = nil) async throws -> (Rig, WorkspaceSettingsWindowController) {
        let rig = try await Rig.open("Demo", on: engine, edit: edit)
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        sc.tabs.selectTabViewItem(withIdentifier: "audio")
        return (rig, sc)
    }

    /// Lets the engine run for a while: a status (about once a second) reports its device.
    private func status(_ rig: Rig) async throws {
        try await rig.advance(1.5)
        await assertEventually("a status came") { rig.store.status != nil }
    }

    /// The device goes away (as an interface unplugged): its cues stop, the device list loses it.
    private func loseDevice(_ rig: Rig) async throws {
        guard case .success = await engine.request(.loseDevice()) else { return XCTFail("lose_device") }
        try await rig.advance(1.5)  // the next list read and status see it gone
    }

    private func requests(_ rig: Rig) -> [Request] {
        rig.wire.sent.compactMap { if case .request(_, let r) = $0 { return r } else { return nil } }
    }

    func commands(_ rig: Rig) -> [JSONValue] { rig.wire.commands.map(\.json) }

    /// The engine's mapping of the demo's patch, read back from it.
    private func mapping(_ rig: Rig, of id: ModelID? = nil) async throws -> PatchMapping? {
        guard case .success(let entries) = await rig.store.listPatchMappings() else {
            XCTFail("list_patch_mappings")
            return nil
        }
        return entries.first { $0.patch == (id ?? patch) }?.mapping
    }

    /// Picks `title` in a pop-up as a click would.
    private func pick(_ title: String, in popup: NSPopUpButton) throws {
        let item = try XCTUnwrap(popup.item(withTitle: title), "\(popup.itemTitles)")
        popup.select(item)
        _ = popup.target?.perform(popup.action, with: popup)
    }

    /// The editor opened from row `n`'s Edit button (from 1), its first read of the engine done.
    private func edit(row n: Int = 1, in sc: WorkspaceSettingsWindowController) async throws
        -> PatchEditorWindowController
    {
        await assertEventually("row \(n) is drawn") { sc.patchEditButtons.count >= n }
        guard sc.patchEditButtons.count >= n else { throw TestEngineError.notConnected }
        sc.patchEditButtons[n - 1].performClick(nil)
        let editor = try XCTUnwrap(sc.patchEditor, "Edit opened the patch editor")
        await editor.editing?.value
        return editor
    }

    // MARK: Collaboration

    /// Three quick clicks on the Collaboration page, the middle one a right the engine refuses → the reason stays
    /// to be read though the last is accepted, and then goes.
    func testARefusedRightIsReadThoughTheNextClickIsAccepted() async throws {
        let booth = try await TestEngine.start(collaboration: "Booth")
        addTeardownBlock { @MainActor in booth.stop() }
        let rig = try await Rig.open("Demo", on: booth)
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        sc.show(page: .collaboration)
        let pane = sc.collaborationPane
        await pane.refresh()
        var clock: TimeInterval = 0
        var timers: [(after: TimeInterval, work: @MainActor () -> Void)] = []
        pane.now = { clock }
        pane.scheduleClear = { after, work in timers.append((after: after, work: work)) }
        // A computer the engine does not know: its rights are refused.
        let unknown = String(repeating: "a", count: 64)
        func threeClicks() async throws {
            let news = try ServerMessage.decode(
                """
                {"type": "collaboration", "state": {"sharing": false, "ask_first": true, "guests": [
                {"key": "\(unknown)", "name": "Laptop", "address": "127.0.0.1",
                "rights": {"view": true, "edit": false, "control": false}}]}}
                """)
            XCTAssertEqual(rig.store.receive(news), .applied)
            pane.askCheck.performClick(nil)
            try XCTUnwrap(pane.editBoxes.first).performClick(nil)
            pane.askCheck.performClick(nil)
            await pane.answered()
        }
        try await threeClicks()
        XCTAssertEqual(pane.refusals, 1)
        XCTAssertNotEqual(pane.messageLabel.stringValue, "", "the last click took the reason away")
        let first = try XCTUnwrap(timers.last)
        XCTAssertEqual(first.after, RemoteStrip.leastShown)
        // One said meanwhile has its own time.
        clock = 1
        try await threeClicks()
        XCTAssertEqual(pane.refusals, 2)
        first.work()
        XCTAssertNotEqual(pane.messageLabel.stringValue, "")
        clock = 1 + RemoteStrip.leastShown
        try XCTUnwrap(timers.last).work()
        XCTAssertEqual(pane.messageLabel.stringValue, "")
    }

    // MARK: Opening

    func testTheFooterGearOpensTheSettingsWindowAndReadsTheEngine() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        XCTAssertTrue(wc.footer.settingsButton.isEnabled)
        wc.footer.settingsButton.performClick(nil)
        let sc = wc.settingsWindow
        XCTAssertTrue(sc.window?.isVisible == true)
        await assertEventually { sc.patchDevicePopups.first?.itemTitles.contains(self.device) == true }
        sc.close()
    }

    /// Esc with the settings window, the patch editor, the launcher or Missing Files key panics (the app's
    /// key monitor) and is then taken by the window itself: a plain window's own cancelOperation answers Esc with macOS's
    /// "no such key" beep, which no test can hear, so this checks the window answers it instead.
    func testEscInTheSettingsWindowAndPatchEditorIsTakenWithNoBeep() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        wc.footer.settingsButton.performClick(nil)
        let sc = wc.settingsWindow
        addTeardownBlock { @MainActor in sc.close() }
        let patch = try XCTUnwrap(rig.store.model?.patches.first?.id)
        let editor = PatchEditorWindowController(model: WorkspaceSettingsModel(store: rig.store), patch: patch)
        let esc = #selector(NSResponder.cancelOperation(_:))
        let beeping = class_getMethodImplementation(NSWindow.self, esc)
        let launcher = LauncherWindowController()
        let missing = MissingFilesWindowController(store: rig.store, title: "Demo")
        let windows = [sc.window, editor.window, launcher.window, missing.window]
        for window in try windows.map({ try XCTUnwrap($0) }) {
            XCTAssertNotEqual(
                class_getMethodImplementation(Swift.type(of: window), esc), beeping, "\(window.title) takes Esc itself")
            window.cancelOperation(nil)
        }
        XCTAssertTrue(sc.window?.isVisible == true, "Esc leaves the settings window open")
    }

    func testTheFileMenuHasWorkspaceSettingsOnCommandComma() {
        let item = MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.file") }?.items
            .first { $0.title == loc("menu.file.workspaceSettings") }?.submenu?.items
            .first { $0.action == #selector(AppDelegate.showWorkspaceSettings(_:)) }
        XCTAssertEqual(item?.title, loc("menu.file.workspaceSettings.window"))
        XCTAssertEqual(item?.keyEquivalent, ",")
    }

    // MARK: The patch table

    /// Checklist: Workspace Settings, Audio → a table with one row per output patch: its name (typed
    /// in place), a device pop-up, an Edit button and a remove button; a button below adds a patch;
    /// the level limits sit on the same page.
    func testAudioSettingsShowAPatchTableWithNameDeviceEditRemoveAddAndTheLimits() async throws {
        let (rig, sc) = try await open()
        let audio = try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
        XCTAssertEqual(sc.patchNameFields.map(\.stringValue), ["Main"])
        XCTAssertEqual(sc.patchDevicePopups.first?.titleOfSelectedItem, device)
        XCTAssertEqual(
            sc.patchDevicePopups.first?.itemTitles,
            [
                loc("settings.audio.noDevice"), "", String(format: loc("settings.audio.systemOutput"), device), "",
                device,
            ])
        XCTAssertEqual(sc.patchEditButtons.first?.title, loc("settings.audio.edit"))
        XCTAssertFalse(try XCTUnwrap(sc.patchRemoveButtons.first).isEnabled, "the last patch cannot go")
        for control in [sc.patchAddButton, sc.maxLimitField, sc.minLimitField] + sc.patchNameFields as [NSView] {
            XCTAssertTrue(control.isDescendant(of: audio), "\(control) is on the Audio page")
        }

        // A button adds a patch, which gets its own row.
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchNameFields.count == 2 }
        XCTAssertEqual(sc.patchNameFields[1].stringValue, String(format: loc("settings.audio.newPatchName"), 2))
        XCTAssertEqual(rig.store.model?.patches.count, 2)

        // The name is typed in place.
        try type("Surrounds", into: sc.patchNameFields[1])
        await assertEventually { rig.store.model?.patches.last?.raw["name"]?.stringValue == "Surrounds" }
        await assertEventually { sc.patchNameFields.map(\.stringValue) == ["Main", "Surrounds"] }

        // Its remove button removes it.
        XCTAssertTrue(sc.patchRemoveButtons[1].isEnabled)
        sc.patchRemoveButtons[1].performClick(nil)
        await assertEventually { sc.patchNameFields.count == 1 }
        XCTAssertEqual(rig.store.model?.patches.count, 1)
        // The limits are the workspace's.
        XCTAssertEqual(sc.maxLimitField.stringValue, "12")
        XCTAssertEqual(sc.minLimitField.stringValue, "-60")
    }

    /// At the least window size a name of a few words reads whole in the patch table; one emptied says
    /// the patch is untitled, in the field and wherever a warning names it.
    func testAPatchNameReadsWholeAtTheLeastSizeAndAnEmptyOneSaysItIsUntitled() async throws {
        let (rig, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        try type("Main Left and Right", into: sc.patchNameFields[0])
        await assertEventually { rig.store.model?.patches.first?.raw["name"]?.stringValue == "Main Left and Right" }
        await sc.edits.answered()
        window.contentView?.layoutSubtreeIfNeeded()
        let field = sc.patchNameFields[0]
        let needed = try XCTUnwrap(field.cell).cellSize(forBounds: NSRect(x: 0, y: 0, width: 10_000, height: 100))
        XCTAssertLessThanOrEqual(needed.width, field.frame.width, "the name is cut")

        try type("", into: field)
        await assertEventually { rig.store.model?.patches.first?.raw["name"]?.stringValue == "" }
        await sc.edits.answered()
        XCTAssertEqual(sc.patchNameFields[0].placeholderString, loc("settings.audio.untitledPatch"))
        let id = try XCTUnwrap(rig.store.model?.patches.first?.id)
        XCTAssertEqual(WarningRows.labeler(rig.store.model)(id), loc("settings.audio.untitledPatch"))
        let editor = sc.openPatchEditor(id)
        XCTAssertEqual(editor.nameField.placeholderString, loc("settings.audio.untitledPatch"))
    }

    /// A patch name holds the caret, so the table is not redrawn when an undo brings a patch back
    /// above the drawn ones: a device chosen in the row drawn "Patch 3" is Patch 3's, not that of
    /// the patch now at its place in the list.
    func testAControlOfADrawnPatchRowActsOnThatPatchWhileANameHoldsTheCaret() async throws {
        let (rig, sc) = try await open()
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchNameFields.count == 2 }
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchNameFields.count == 3 }
        XCTAssertEqual(sc.patchNameFields.map(\.stringValue).count, 3)
        let second = try XCTUnwrap(sc.patchNameFields[1].stringValue)
        sc.patchRemoveButtons[1].performClick(nil)
        await assertEventually { sc.patchNameFields.count == 2 }
        let third = sc.patchNameFields[1].stringValue
        await sc.edits.answered()
        // The caret in Main's name; the removal is undone from the workspace.
        XCTAssertTrue(sc.window?.makeFirstResponder(sc.patchNameFields[0]) == true)
        _ = await rig.store.undo()
        try await rig.advance(1.5)
        await assertEventually("natural reread") { sc.model.patches.count == 3 }
        XCTAssertEqual(sc.model.patches.map(\.name), ["Main", second, third], "the model has all three")
        XCTAssertEqual(sc.patchNameFields.map(\.stringValue), ["Main", third], "the table is as drawn")
        // "No device" chosen in the drawn row of the third patch (a new patch starts on the device).
        XCTAssertEqual(sc.model.patches.map { $0.mapping?.device }, [device, device, device])
        try pick(loc("settings.audio.noDevice"), in: sc.patchDevicePopups[1])
        await assertEventually("the third patch has no device") {
            sc.model.patches.first { $0.name == third }?.mapping?.device == nil
        }
        XCTAssertEqual(
            sc.model.patches.first { $0.name == second }?.mapping?.device, device, "\(second) is not touched")
    }

    /// A name clicked into while a table action is still on its way keeps its caret and its typed
    /// text: the action's redraw waits for the typing to end (it must not take the caret).
    func testTheCaretOfANameClickedIntoAfterAnActionSurvivesTheActionsRedraw() async throws {
        let (_, sc) = try await open()
        try pick(loc("settings.audio.noDevice"), in: sc.patchDevicePopups[0])
        // The action has not finished (it needs the engine): the operator clicks into the name and types.
        let field = sc.patchNameFields[0]
        XCTAssertTrue(sc.window?.makeFirstResponder(field) == true)
        field.currentEditor()?.string = "Front"
        await sc.edits.answered()
        XCTAssertNotNil(field.currentEditor(), "the caret is still in the name")
        XCTAssertEqual(field.currentEditor()?.string, "Front", "and what was typed")
        // Leaving the field commits it, and the table then shows the action's result too.
        _ = sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        await assertEventually("renamed and on no device") {
            sc.model.patches.first?.name == "Front" && sc.model.patches.first?.mapping == nil
                && sc.patchDevicePopups.first?.titleOfSelectedItem == loc("settings.audio.noDevice")
        }
    }

    /// A name only clicked into and left untouched sends nothing: it does not put the drawn name back
    /// over a rename made meanwhile (another client, an undo); text actually typed still commits.
    func testAPatchNameLeftUntouchedSendsNothingAndTypedTextStillCommits() async throws {
        let (rig, sc) = try await open()
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchNameFields.count == 2 }
        await sc.edits.answered()
        let id = try XCTUnwrap(rig.store.model?.patches.last?.id)
        func engineName() -> String? {
            rig.store.model?.patches.first { $0.id == id }?.raw["name"]?.stringValue
        }
        XCTAssertEqual(engineName(), "Patch 2")
        let field = sc.patchNameFields[1]
        XCTAssertTrue(sc.window?.makeFirstResponder(field) == true)
        await sc.model.renamePatch(id, to: "Other")
        XCTAssertEqual(engineName(), "Other")
        _ = sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(engineName(), "Other", "the untouched name did not undo the rename")
        // Typed text commits.
        await assertEventually("drawn again") { sc.patchNameFields.map(\.stringValue) == ["Main", "Other"] }
        let again = sc.patchNameFields[1]
        XCTAssertTrue(sc.window?.makeFirstResponder(again) == true)
        again.currentEditor()?.string = "Typed"
        _ = sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        await assertEventually("typed name sent") { engineName() == "Typed" }
    }

    /// A workspace with no output patch and no network destination says what belongs in each table,
    /// and the sentence goes when the first row is added.
    func testEmptyPatchAndDestinationTablesSayWhatBelongsInThemUntilOneIsAdded() async throws {
        let (_, sc) = try await open { folder in
            let url = folder.appendingPathComponent("Demo.openlab")
            var show = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
            show["workspace"]?.set("patches", .array([]))
            show["workspace"]?.set("network_patches", .array([]))
            try show.text().write(to: url, atomically: true, encoding: .utf8)
        }
        let patches = try XCTUnwrap(sc.patchEmptyLabel)
        await assertEventually("no patch: the sentence shows") { !patches.isHidden }
        XCTAssertEqual(patches.stringValue, loc("settings.audio.empty"))
        sc.patchAddButton.performClick(nil)
        await assertEventually("a patch: the sentence goes") { patches.isHidden }
        sc.tabs.selectTabViewItem(withIdentifier: "network")
        let destinations = try XCTUnwrap(sc.networkEmptyLabel)
        await assertEventually("no destination: the sentence shows") { !destinations.isHidden }
        XCTAssertEqual(destinations.stringValue, loc("settings.network.empty"))
        sc.networkAddButton.performClick(nil)
        await assertEventually("a destination: the sentence goes") { destinations.isHidden }
    }

    /// A network address half typed while a table action is on its way keeps its caret and text: the
    /// action's redraw waits, nothing is sent until the field is left, and the table is then drawn.
    func testAHalfTypedNetworkAddressSurvivesAnActionsRedrawAndIsSentOnLeavingTheField() async throws {
        let (rig, sc) = try await open()
        sc.tabs.selectTabViewItem(withIdentifier: "network")
        await assertEventually { sc.shownNetwork?.count == 1 }
        let rows = sc.shownNetwork?.count ?? 0
        func hostsSent() -> Int {
            rig.wire.commands.filter {
                $0.json["type"]?.stringValue == "set_network_patch_property"
                    && $0.json["property"]?["type"]?.stringValue == "host"
            }.count
        }
        let before = hostsSent()
        sc.networkAddButton.performClick(nil)  // the action, on its way
        let address = try XCTUnwrap(sc.networkFields.first { $0.identifier?.rawValue == "host" })
        XCTAssertTrue(sc.window?.makeFirstResponder(address) == true)
        address.currentEditor()?.string = "10.0."
        await sc.edits.answered()
        XCTAssertNotNil(address.currentEditor(), "the caret is still in the address")
        XCTAssertEqual(address.currentEditor()?.string, "10.0.", "with what was typed")
        XCTAssertEqual(hostsSent(), before, "nothing sent while it is typed")
        _ = sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        await assertEventually("sent, and the table drawn with both rows") {
            sc.networkFields.count == 3 * (rows + 1)
                && rig.store.model?.networkPatches.first?.raw["host"]?.stringValue == "10.0."
        }
        XCTAssertEqual(hostsSent(), before + 1)
    }

    /// Types `text` into `field` and leaves the caret there, as keys do (no Return, no Tab yet).
    func typeKeeping(_ text: String, in field: NSTextField) throws {
        let window = try XCTUnwrap(field.window)
        window.makeFirstResponder(field)
        let editor = try XCTUnwrap(field.currentEditor(), "the field is being edited")
        editor.string = text
        (field.delegate as? NSTextFieldDelegate)?.controlTextDidChange?(
            Notification(name: NSControl.textDidChangeNotification, object: field))
    }

    private func networkField(_ sc: WorkspaceSettingsWindowController, _ key: String) throws -> NSTextField {
        try XCTUnwrap(sc.networkFields.first { $0.identifier?.rawValue == key })
    }

    private func engineNetwork(_ rig: Rig, _ key: String) -> JSONValue? {
        rig.store.model?.networkPatches.first?.raw[key]
    }

    private func networkSent(_ rig: Rig) -> Int {
        rig.wire.commands.filter { $0.json["type"]?.stringValue == "set_network_patch_property" }.count
    }

    /// The network page with its one destination drawn.
    private func openNetwork() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await open()
        sc.tabs.selectTabViewItem(withIdentifier: "network")
        await assertEventually { sc.shownNetwork?.count == 1 }
        return (rig, sc)
    }

    /// What a destination's cues send is chosen on its row, and at the least window the row's controls
    /// keep clear of each other.
    func testWhatADestinationSendsIsChosenOnItsRow() async throws {
        let (rig, sc) = try await openNetwork()
        let popup = try XCTUnwrap(sc.networkMessagePopups.first)
        XCTAssertEqual(popup.titleOfSelectedItem, loc("settings.network.message.osc"))
        for type in ["hex", "text", "osc"] {
            popup.selectItem(withTitle: loc("settings.network.message.\(type)"))
            XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
            await assertEventually {
                NetworkMessageType(patch: rig.store.model!.networkPatches[0].raw).rawValue == type
            }
        }
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        window.contentView?.layoutSubtreeIfNeeded()
        let row: [NSView] =
            [try networkField(sc, "name"), popup, sc.networkTransportPopups[0], sc.networkInterfacePopups[0]]
            + [try networkField(sc, "host"), try networkField(sc, "port"), sc.networkDeleteButtons[0]]
        let frames = row.map { $0.convert($0.bounds, to: sc.networkGrid) }
        for (a, b) in zip(frames, frames.dropFirst()) { XCTAssertLessThanOrEqual(a.maxX, b.minX, "\(frames)") }
        XCTAssertLessThanOrEqual(frames.last!.maxX, sc.networkGrid.bounds.maxX + 0.5)
        XCTAssertGreaterThanOrEqual(popup.frame.width, popup.intrinsicContentSize.width, "its words are whole")
    }

    /// Typed wrong, Tab to the next field, Shift-Tab back, the right value typed again, Tab on: the
    /// engine has the right value, whatever the table was drawn with.
    func testAnAddressTypedWrongThenRightAgainAcrossTabsEndsRightInTheEngine() async throws {
        let (rig, sc) = try await openNetwork()
        let original = try XCTUnwrap(engineNetwork(rig, "host")?.stringValue)
        let host = try networkField(sc, "host")
        let port = try networkField(sc, "port")
        try typeKeeping("10.9.9.9", in: host)
        sc.window?.makeFirstResponder(port)
        await sc.edits.answered()
        await assertEventually("the wrong address is stored") { engineNetwork(rig, "host")?.stringValue == "10.9.9.9" }
        try typeKeeping(original, in: host)
        sc.window?.makeFirstResponder(port)
        await sc.edits.answered()
        sc.window?.makeFirstResponder(nil)
        await assertEventually("the right address is back") { engineNetwork(rig, "host")?.stringValue == original }
        XCTAssertEqual(host.stringValue, original)
    }

    func testAPortTypedWrongThenRightAgainAcrossTabsEndsRightInTheEngine() async throws {
        let (rig, sc) = try await openNetwork()
        let original = try XCTUnwrap(engineNetwork(rig, "port")?.doubleValue)
        let host = try networkField(sc, "host")
        let port = try networkField(sc, "port")
        try typeKeeping("9999", in: port)
        sc.window?.makeFirstResponder(host)
        await sc.edits.answered()
        await assertEventually("the wrong port is stored") { engineNetwork(rig, "port")?.doubleValue == 9999 }
        try typeKeeping(String(Int(original)), in: port)
        sc.window?.makeFirstResponder(host)
        await sc.edits.answered()
        sc.window?.makeFirstResponder(nil)
        await assertEventually("the right port is back") { engineNetwork(rig, "port")?.doubleValue == original }
        XCTAssertEqual(port.stringValue, String(Int(original)))
    }

    /// A field clicked into and left untouched sends nothing and does not put its text over a change
    /// made meanwhile; Esc drops what was typed and sends nothing.
    func testAnUntouchedNetworkFieldSendsNothingAndEscRestoresIt() async throws {
        let (rig, sc) = try await openNetwork()
        let host = try networkField(sc, "host")
        let before = networkSent(rig)
        sc.window?.makeFirstResponder(host)
        let other = await rig.store.send(
            command: .setNetworkPatch(try XCTUnwrap(sc.shownNetwork?.first?.id), "host", .string("10.1.1.1")))
        guard case .success = other else { return XCTFail("another client") }
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(networkSent(rig), before + 1, "only the other client's command")
        XCTAssertEqual(engineNetwork(rig, "host")?.stringValue, "10.1.1.1")
        await assertEventually("drawn with the engine's address") {
            (try? self.networkField(sc, "host"))?.stringValue == "10.1.1.1"
        }
        // Esc: typed, then dropped.
        let again = try networkField(sc, "host")
        try typeKeeping("172.16.0.9", in: again)
        _ = sc.control(
            again, textView: try XCTUnwrap(again.currentEditor() as? NSTextView),
            doCommandBy: #selector(NSResponder.cancelOperation(_:)))
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(networkSent(rig), before + 1, "Esc sent nothing")
        XCTAssertEqual(engineNetwork(rig, "host")?.stringValue, "10.1.1.1")
        await assertEventually("the field shows the engine's address") {
            (try? self.networkField(sc, "host"))?.stringValue == "10.1.1.1"
        }
    }

    /// A typed value equal to what the field was drawn with still leaves the engine equal to the field;
    /// a refused one shows its message and the engine's value.
    func testATypedNetworkValueNeverLeavesTheEngineDifferentFromTheField() async throws {
        let (rig, sc) = try await openNetwork()
        let same = try XCTUnwrap(engineNetwork(rig, "host")?.stringValue)
        try typeKeeping(same, in: try networkField(sc, "host"))
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(engineNetwork(rig, "host")?.stringValue, same)
        XCTAssertEqual(try networkField(sc, "host").stringValue, same)
        let port = try XCTUnwrap(engineNetwork(rig, "port")?.doubleValue)
        try typeKeeping("not a port", in: try networkField(sc, "port"))
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(sc.model.message, loc("settings.network.badPort"))
        XCTAssertEqual(engineNetwork(rig, "port")?.doubleValue, port)
        await assertEventually("the port field shows the engine's") {
            (try? self.networkField(sc, "port"))?.stringValue == String(Int(port))
        }
    }

    /// The same sequence for a patch name: typed wrong, to the next name, back, typed right again.
    func testAPatchNameTypedWrongThenRightAgainAcrossTabsEndsRightInTheEngine() async throws {
        let (rig, sc) = try await open()
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchNameFields.count == 2 }
        await sc.edits.answered()
        let first = sc.patchNameFields[0]
        let second = sc.patchNameFields[1]
        func engineName() -> String? { rig.store.model?.patches.first?.raw["name"]?.stringValue }
        XCTAssertEqual(engineName(), "Main")
        try typeKeeping("Wrong", in: first)
        sc.window?.makeFirstResponder(second)
        await sc.edits.answered()
        await assertEventually("wrong is stored") { engineName() == "Wrong" }
        try typeKeeping("Main", in: first)
        sc.window?.makeFirstResponder(second)
        await sc.edits.answered()
        sc.window?.makeFirstResponder(nil)
        await assertEventually("Main is back") { engineName() == "Main" }
        XCTAssertEqual(first.stringValue, "Main")
    }

    /// A name typed wrong then right, the answers late, an untouched field left between: in order.
    func testAPatchNameTypedWrongThenRightEndsRightWhenTheAnswersComeLate() async throws {
        let (rig, sc) = try await open()
        let field = sc.patchNameFields[0]
        func engineName() -> String? { rig.store.model?.patches.first?.raw["name"]?.stringValue }
        rig.wire.holdResults = true
        try typeKeeping("Wrong", in: field)
        sc.window?.makeFirstResponder(nil)
        sc.window?.makeFirstResponder(field)
        sc.window?.makeFirstResponder(nil)
        try typeKeeping("Main", in: field)
        sc.window?.makeFirstResponder(nil)
        await settle()
        release(rig)
        await sc.edits.answered()
        XCTAssertEqual(engineName(), "Main")
        XCTAssertEqual(
            commands(rig).filter { $0["property"]?["type"]?.stringValue == "name" }.compactMap {
                $0["property"]?["value"]?.stringValue
            }, ["Wrong", "Main"])
        await assertEventually { sc.patchNameFields.map(\.stringValue) == ["Main"] }
    }

    /// A port that will be refused, then a right one queued behind it: the right one is stored and no
    /// refusal stays up.
    func testARightPortTypedAfterAWrongOneIsStoredWhenTheAnswersComeLate() async throws {
        let (rig, sc) = try await openNetwork()
        let host = try networkField(sc, "host")
        let port = try networkField(sc, "port")
        rig.wire.holdResults = true
        try typeKeeping("10.9.9.9", in: host)
        sc.window?.makeFirstResponder(port)  // its answer holds the ones after it
        try typeKeeping("no port", in: port)
        sc.window?.makeFirstResponder(host)
        try typeKeeping("9001", in: port)
        sc.window?.makeFirstResponder(host)
        await settle()
        release(rig)
        await sc.edits.answered()
        XCTAssertEqual(engineNetwork(rig, "port")?.doubleValue, 9001)
        XCTAssertEqual(port.stringValue, "9001")
        XCTAssertNil(sc.model.message)
    }

    /// A refusal that comes while newer text is typed in the field leaves that text alone, and says why.
    func testARefusalWhileNewerTextIsTypedLeavesTheTyping() async throws {
        let (rig, sc) = try await openNetwork()
        let host = try networkField(sc, "host")
        let port = try networkField(sc, "port")
        rig.wire.holdResults = true
        try typeKeeping("10.9.9.9", in: host)
        sc.window?.makeFirstResponder(port)
        try typeKeeping("no port", in: port)
        sc.window?.makeFirstResponder(host)
        try typeKeeping("90", in: port)
        await settle()
        release(rig)
        await sc.edits.answered()
        await assertEventually("why") { sc.messageLabel.stringValue == loc("settings.network.badPort") }
        XCTAssertEqual(port.currentEditor()?.string, "90", "the typing goes on")
        try typeKeeping("9001", in: port)
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(engineNetwork(rig, "port")?.doubleValue, 9001)
        XCTAssertEqual(try networkField(sc, "port").stringValue, "9001")
    }

    /// A refusal is not hidden by the edit of another field that was already on its way.
    func testARefusalStaysUpWhenALaterEditOfAnotherFieldIsTaken() async throws {
        let (rig, sc) = try await openNetwork()
        let host = try networkField(sc, "host")
        let port = try networkField(sc, "port")
        let before = engineNetwork(rig, "port")?.doubleValue
        try typeKeeping("no port", in: port)
        sc.window?.makeFirstResponder(host)
        try typeKeeping("10.9.9.9", in: host)
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(engineNetwork(rig, "host")?.stringValue, "10.9.9.9")
        XCTAssertEqual(engineNetwork(rig, "port")?.doubleValue, before)
        await assertEventually { sc.messageLabel.stringValue == loc("settings.network.badPort") }
    }

    /// An address on its way, then the row's remove button: in that order, so the destination goes and
    /// nothing is refused.
    func testRemovingADestinationWhoseAddressIsOnItsWayRunsAfterIt() async throws {
        let (rig, sc) = try await openNetwork()
        let host = try networkField(sc, "host")
        rig.wire.holdResults = true
        try typeKeeping("10.9.9.9", in: host)
        sc.window?.makeFirstResponder(try networkField(sc, "port"))
        try typeKeeping("10.9.9.10", in: host)
        sc.networkDeleteButtons[0].performClick(nil)
        await settle()
        release(rig)
        await sc.edits.answered()
        await assertEventually("gone") { rig.store.model?.networkPatches.isEmpty == true }
        XCTAssertNil(sc.model.message)
        XCTAssertEqual(
            commands(rig).suffix(3).compactMap { $0["type"]?.stringValue },
            ["set_network_patch_property", "set_network_patch_property", "remove_network_patch"])
    }

    /// Another client removes the destination an address is typed in: nothing is sent, and a line says so.
    func testAnAddressTypedInADestinationThatIsGoneGoesNowhereAndSaysSo() async throws {
        let (rig, sc) = try await openNetwork()
        await sc.model.addNetworkPatch()
        await assertEventually { sc.networkFields.count == 6 }
        let first = try XCTUnwrap(rig.store.model?.networkPatches.first?.id)
        let kept = rig.store.model?.networkPatches.last
        try typeKeeping("10.9.9.9", in: try networkField(sc, "host"))
        guard case .success = await rig.store.send(command: .removeNetworkPatch(first)) else { return XCTFail() }
        await settle()
        XCTAssertEqual(try networkField(sc, "host").currentEditor()?.string, "10.9.9.9", "the typing goes on")
        let sent = networkSent(rig)
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(networkSent(rig), sent, "nothing sent")
        XCTAssertEqual(rig.store.model?.networkPatches, kept.map { [$0] })
        await assertEventually("said") { sc.messageLabel.stringValue == loc("settings.rowGone") }
        await assertEventually { sc.networkFields.count == 3 }
    }

    /// A destination removed and brought back while the caret is in another one: its row goes and
    /// comes back with it.
    func testADestinationRemovedAndBroughtBackWhileTypingInAnotherShowsAgain() async throws {
        let (rig, sc) = try await openNetwork()
        await sc.model.addNetworkPatch()
        await assertEventually { sc.networkFields.count == 6 }
        let second = try XCTUnwrap(rig.store.model?.networkPatches.last?.id)
        try typeKeeping("10.9.9.9", in: try networkField(sc, "host"))
        guard case .success = await rig.store.send(command: .removeNetworkPatch(second)) else { return XCTFail() }
        await assertEventually { sc.networkFields[3].isHiddenOrHasHiddenAncestor }
        _ = await rig.store.undo()
        await assertEventually { !sc.networkFields[3].isHiddenOrHasHiddenAncestor }
        XCTAssertEqual(try networkField(sc, "host").currentEditor()?.string, "10.9.9.9")
    }

    // MARK: Leaving the window with text typed

    /// One page's field and the engine's value for it.
    private struct Typed {
        var page: SettingsPage
        var field: (WorkspaceSettingsWindowController) -> NSTextField?
        var engine: (Rig) -> String?
        var texts: [String]
    }

    private var typedPages: [Typed] {
        [
            Typed(
                page: .network, field: { sc in sc.networkFields.first { $0.identifier?.rawValue == "host" } },
                engine: { $0.store.model?.networkPatches.first?.raw["host"]?.stringValue },
                texts: ["10.1.1.1", "10.1.1.2", "10.1.1.3"]),
            Typed(
                page: .osc, field: { $0.oscCodeFields.first },
                engine: { OscAccessTable(settings: $0.store.model?.settings).rows.first?.passcode },
                texts: ["0001", "0002", "0003"]),
            Typed(
                page: .audio, field: { $0.patchNameFields.first },
                engine: { $0.store.model?.patches.first?.raw["name"]?.stringValue }, texts: ["One", "Two", "Three"]),
            Typed(
                page: .audio, field: { $0.maxLimitField },
                engine: {
                    $0.store.model.flatMap { $0.settings["output_max_db"]?.doubleValue }.map { String(Int($0)) }
                },
                texts: ["11", "10", "9"]),
            Typed(
                page: .general, field: { $0.panicField },
                engine: { $0.store.model?.settings["panic_duration"]?.doubleValue.map { String(Int($0)) } },
                texts: ["7", "8", "9"]),
            Typed(
                page: .general, field: { $0.goIntervalField },
                engine: { $0.store.model?.settings["min_go_interval"]?.doubleValue.map { String(Int($0)) } },
                texts: ["1", "2", "3"]),
        ]
    }

    /// Text typed and left in a field of any page is sent when the window goes, by Done, by Close
    /// (Cmd-W and the close button) and by the window being closed; the next opening sends nothing.
    func testTextTypedIsSentWhenTheWindowGoesAndNotAtTheNextOpening() async throws {
        let (rig, sc) = try await open()
        guard case .success = await rig.store.send(command: .addOscPasscode("1234", rights: .all, at: 0)) else {
            return XCTFail("osc")
        }
        await assertEventually { !sc.oscCodeFields.isEmpty }
        let window = try XCTUnwrap(sc.window)
        let ways: [(String, () -> Void)] = [
            ("Done", { sc.doneButton.performClick(nil) }), ("Close", { window.performClose(nil) }),
            ("close", { window.close() }),
        ]
        for typed in typedPages {
            for ((way, leave), text) in zip(ways, typed.texts) {
                let what = "\(typed.page), \(way), \(text)"
                await sc.present().value
                sc.show(page: typed.page)
                try typeKeeping(text, in: try XCTUnwrap(typed.field(sc), what))
                leave()
                await assertEventually("\(what): sent") { typed.engine(rig) == text }
                await sc.edits.answered()
                await settle()
                await assertEventually("\(what): closed") { !window.isVisible }
                let sent = commands(rig).count
                await sc.present().value
                await sc.edits.answered()
                XCTAssertEqual(commands(rig).count, sent, "\(what): the opening sends nothing")
                XCTAssertEqual(typed.field(sc)?.stringValue, text, what)
            }
        }
    }

    /// Text typed on a page is sent when another page is shown.
    func testTextTypedIsSentWhenAnotherPageIsShown() async throws {
        let (rig, sc) = try await open()
        for typed in typedPages where typed.page != .osc {
            sc.show(page: typed.page)
            try typeKeeping(typed.texts[0], in: try XCTUnwrap(typed.field(sc)))
            sc.show(page: .keys)
            await assertEventually("\(typed.page)") { typed.engine(rig) == typed.texts[0] }
        }
    }

    /// Text that is refused as the window goes: the window is there again with the reason and the
    /// engine's value, and goes at the next Done.
    func testTextRefusedAsTheWindowGoesBringsItBackWithTheReason() async throws {
        let (rig, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        sc.show(page: .general)
        let before = sc.panicField.stringValue
        try typeKeeping("sixty", in: sc.panicField)
        sc.doneButton.performClick(nil)
        let why = sc.model.rangeText(0...60)
        await assertEventually("shown again with the reason") {
            window.isVisible && sc.messageLabel.stringValue == why && sc.panicField.stringValue == before
        }
        XCTAssertEqual(rig.store.model?.settings["panic_duration"]?.doubleValue, Double(before))
        sc.doneButton.performClick(nil)
        XCTAssertFalse(window.isVisible)
        await settle()
        XCTAssertFalse(window.isVisible, "it stays closed")
    }

    /// A refusal puts no window on screen that was never there (a scenario draws it off screen), nor one
    /// that went with its workspace.
    func testARefusalPutsUpNoWindowThatWasNeverShownOrWentWithItsWorkspace() async throws {
        let (_, shown) = try await open()
        let unshown = WorkspaceSettingsWindowController(store: shown.model.store)
        for sc in [unshown, shown] {
            sc.show(page: .general)
            try typeKeeping("sixty", in: sc.panicField)
            sc.window?.makeFirstResponder(nil)
            if sc === shown { sc.close() }
            await sc.edits.answered()
            XCTAssertNotNil(sc.model.message)
            XCTAssertFalse(sc.window?.isVisible == true)
        }
    }

    /// AppKit orders a closed window in again when a field last typed in has `enabled` set, the same value
    /// too (it watches the key). What can be shown without an active app: after the commit and the
    /// redraws that follow it, nothing is set on the field that did not change.
    func testACommittedFieldIsNotSetAgainToWhatItIs() async throws {
        let (_, sc) = try await open()
        for (field, page) in [
            (sc.panicField, SettingsPage.general), (sc.maxLimitField, .audio), (sc.patchNameFields[0], .audio),
            (sc.networkFields[1], .network),
        ] {
            await sc.present().value
            sc.show(page: page)
            var set: [String] = []
            let watches = [
                field.observe(\.isEnabled) { _, _ in MainActor.assumeIsolated { set.append("enabled") } },
                field.observe(\.isEditable) { _, _ in MainActor.assumeIsolated { set.append("editable") } },
                field.observe(\.isHidden) { _, _ in MainActor.assumeIsolated { set.append("hidden") } },
            ]
            try typeKeeping("7", in: field)
            sc.doneButton.performClick(nil)
            await sc.edits.answered()
            await settle()
            sc.redraw()
            XCTAssertEqual(set, [], "\(page) \(field.key)")
            for watch in watches { watch.invalidate() }
        }
    }

    /// Text typed in a field that stops being usable (another client turned it off) stays there, unsent,
    /// until the operator leaves the field.
    func testAFieldTurnedOffWhileTypedInCommitsOnlyWhenItIsLeft() async throws {
        let (rig, sc) = try await open()
        sc.show(page: .general)
        try typeKeeping("5", in: sc.autoNumberField)
        let sent = commands(rig).count
        guard case .success = await rig.store.send(command: .setSwitch(.autoNumberNewCues, false)) else {
            return XCTFail()
        }
        await assertEventually { sc.autoNumberCheck.state == .off }
        await settle()
        XCTAssertEqual(commands(rig).count, sent + 1, "only the switch")
        XCTAssertEqual(sc.autoNumberField.currentEditor()?.string, "5", "the typing goes on")
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(sc.model.autoNumberStep, 5)
        await assertEventually("off now that it is left") { !sc.autoNumberField.isEnabled }
    }

    // MARK: How long a refusal stays up

    /// Esc, leaving the field with the engine's value, and another page take a refusal away.
    func testARefusalGoesWhenItsFieldIsRevertedOrLeftOrThePageIsChanged() async throws {
        let (_, sc) = try await open()
        sc.show(page: .general)
        func refuse() async throws {
            try typeKeeping("sixty", in: sc.panicField)
            sc.window?.makeFirstResponder(nil)
            await assertEventually { sc.messageLabel.stringValue == sc.model.rangeText(0...60) }
        }
        try await refuse()
        try typeKeeping("61", in: sc.panicField)
        _ = sc.control(
            sc.panicField, textView: try XCTUnwrap(sc.panicField.currentEditor() as? NSTextView),
            doCommandBy: #selector(NSResponder.cancelOperation(_:)))
        XCTAssertEqual(sc.messageLabel.stringValue, "", "Esc")
        try await refuse()
        sc.window?.makeFirstResponder(sc.panicField)
        sc.window?.makeFirstResponder(nil)
        await assertEventually("left untouched") { sc.messageLabel.stringValue.isEmpty }
        try await refuse()
        try typeKeeping("0.5", in: sc.panicField)
        sc.window?.makeFirstResponder(nil)
        await assertEventually("the old value typed") { sc.messageLabel.stringValue.isEmpty }
        try await refuse()
        sc.show(page: .audio)
        XCTAssertEqual(sc.messageLabel.stringValue, "", "another page")
        // The Video pages' own line.
        sc.videoPane.messageLabel.stringValue = "a refusal"
        sc.show(page: .video)
        sc.show(page: .general)
        XCTAssertEqual(sc.videoPane.messageLabel.stringValue, "")
    }

    /// An edit of something else, a check box too, leaves a field's refusal up; a check box clicked goes
    /// out after the edits before it.
    func testAnUnrelatedEditLeavesARefusalUpAndACheckBoxWaitsItsTurn() async throws {
        let (rig, sc) = try await open()
        sc.show(page: .general)
        try typeKeeping("sixty", in: sc.panicField)
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        for box in [sc.keyUpCheck, sc.autoLoadCheck] {
            box.performClick(nil)
            await sc.edits.answered()
            XCTAssertEqual(sc.model.message, sc.model.rangeText(0...60))
        }
        try typeKeeping("3", in: sc.goIntervalField)
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        XCTAssertEqual(sc.model.message, sc.model.rangeText(0...60))
        // In order behind an unanswered edit, shown as clicked meanwhile.
        rig.wire.holdResults = true
        let sent = commands(rig).count
        try typeKeeping("4", in: sc.goIntervalField)
        sc.lockPlayheadCheck.performClick(nil)
        sc.oscEnabledCheck.performClick(nil)
        await settle()
        XCTAssertEqual(commands(rig).count, sent + 1, "the boxes wait")
        sc.redraw()
        XCTAssertEqual([sc.lockPlayheadCheck.state, sc.oscEnabledCheck.state], [.off, .off], "as clicked")
        release(rig)
        await sc.edits.answered()
        XCTAssertEqual(rig.store.isOn(.lockPlayhead), false)
        XCTAssertEqual(rig.store.isOn(.oscEnabled), false)
    }

    /// A range is said in plain numbers.
    func testARangeIsSaidInPlainNumbers() async throws {
        let (_, sc) = try await open()
        let ok = await sc.model.setAutoNumberStep("0")
        XCTAssertFalse(ok)
        let text = try XCTUnwrap(sc.model.message)
        XCTAssertTrue(text.contains("0.001") && text.contains("1000000") && !text.contains("e+"), text)
    }

    // MARK: The editors' windows

    /// Text typed in a patch editor is committed as its window goes, not at its next opening (which may
    /// be during a show).
    func testALevelTypedInThePatchEditorIsSentWhenItsWindowGoesAndNotAtTheNextOpening() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        let window = try XCTUnwrap(editor.window)
        window.makeFirstResponder(editor.mainField)
        editor.mainField.currentEditor()?.string = "-7"
        editor.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: editor.mainField))
        window.performClose(nil)
        await assertEventually("sent") { self.patchLevels(rig).main == -7 }
        let sent = commands(rig).count
        sc.patchEditButtons[0].performClick(nil)
        await editor.editing?.value
        await settle()
        XCTAssertEqual(commands(rig).count, sent, "the opening sends nothing")
    }

    /// The General page's number fields: only clicked into, they send nothing over a change made
    /// meanwhile, and they show it.
    func testAnUntouchedNumberFieldSendsNothingOverAChangeMadeMeanwhile() async throws {
        let (rig, sc) = try await open()
        sc.show(page: .general)
        sc.window?.makeFirstResponder(sc.panicField)
        guard case .success = await rig.store.send(command: .setWorkspaceNumber("panic_duration", 4)) else {
            return XCTFail()
        }
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
        await assertEventually { sc.panicField.stringValue == "4" }
        XCTAssertEqual(rig.store.model?.settings["panic_duration"]?.doubleValue, 4)
    }

    /// The patch on no device with `count` cue outputs, and the table drawn so.
    private func unmappedPatch(_ sc: WorkspaceSettingsWindowController, count: Int) async {
        await sc.model.setOutputCount(patch, count)
        sc.patchDevicePopups.first.map { try? pick(loc("settings.audio.noDevice"), in: $0) }
        await sc.edits.answered()
        await assertEventually("on no device, \(count) outputs, drawn so") {
            let drawn = sc.shownPatchTable?.patches.first
            return drawn?.mapping == nil && drawn?.outputCount == count
                && sc.patchProblemLabels.first?.stringValue == loc("settings.audio.problem.unmapped")
        }
    }

    private func assertRouted(_ rig: Rig, _ why: String) async {
        await assertEventually(why) {
            (try? await self.mapping(rig)) == PatchMapping(device: self.device, channels: [0, 1])
        }
    }

    /// A device put on a patch is sent for the patch's cue outputs as they are now, so no cue output
    /// is left without a route: the count was raised in the patch editor while a name in the table
    /// held the caret.
    func testADeviceChosenInTheTableIsSentForTheCueOutputsThePatchHasNow() async throws {
        let (rig, sc) = try await open()
        await unmappedPatch(sc, count: 1)
        XCTAssertTrue(sc.window?.makeFirstResponder(sc.patchNameFields[0]) == true)
        await sc.model.setOutputCount(patch, 2)
        try pick(device, in: sc.patchDevicePopups[0])
        await assertRouted(rig, "both cue outputs have a route")
    }

    /// An undo that brings the cue outputs back is not read by the table before the choice (the
    /// patches are read from the engine, not from the undo): the mapping is still for all of them.
    func testADeviceChosenRightAfterAnUndoOfTheCueOutputCountIsSentForAllOfThem() async throws {
        let (rig, sc) = try await open()
        await unmappedPatch(sc, count: 2)
        await sc.model.setOutputCount(patch, 1)
        await assertEventually("one output drawn") { sc.shownPatchTable?.patches.first?.outputCount == 1 }
        _ = await rig.store.undo()
        XCTAssertEqual(rig.store.model?.patches.first?.raw["outputs"]?.arrayValue?.count, 2)
        try pick(device, in: sc.patchDevicePopups[0])
        await assertRouted(rig, "both cue outputs have a route")
    }

    /// The same through the patch editor's device pop-up.
    func testTheEditorsDeviceChoiceRightAfterAnUndoOfTheCueOutputCountIsSentForAllOfThem() async throws {
        let (rig, sc) = try await open()
        await unmappedPatch(sc, count: 2)
        let editor = try await edit(in: sc)
        await sc.model.setOutputCount(patch, 1)
        _ = await rig.store.undo()
        try pick(device, in: editor.devicePopup)
        await assertRouted(rig, "both cue outputs have a route")
    }

    /// And the system output item.
    func testTheSystemOutputChoiceRightAfterAnUndoOfTheCueOutputCountIsSentForAllOfThem() async throws {
        let (rig, sc) = try await open()
        await unmappedPatch(sc, count: 2)
        await sc.model.setOutputCount(patch, 1)
        await assertEventually("one output drawn") { sc.shownPatchTable?.patches.first?.outputCount == 1 }
        _ = await rig.store.undo()
        try pick(String(format: loc("settings.audio.systemOutput"), device), in: sc.patchDevicePopups[0])
        await assertEventually("both cue outputs have a route on the system output") {
            let now = try? await self.mapping(rig)
            return now == PatchMapping.systemOutput(channels: [0, 1])
        }
    }

    /// The device set to none in the patch editor while a name in the table holds the caret: the
    /// row follows with the caret kept, and choosing the device again puts the patch back on it.
    func testChoosingTheDrawnDeviceAgainAfterTheEditorClearedItSendsIt() async throws {
        let (rig, sc) = try await open()
        XCTAssertTrue(sc.window?.makeFirstResponder(sc.patchNameFields[0]) == true)
        let row = try XCTUnwrap(sc.model.patches.first)
        await sc.model.setMapping(row, device: nil)
        let none = try await mapping(rig)
        XCTAssertNil(none)
        await assertEventually("the row says so, the caret in its name") {
            sc.patchDevicePopups[0].titleOfSelectedItem == loc("settings.audio.noDevice")
        }
        XCTAssertNotNil(sc.patchNameFields[0].currentEditor())
        try pick(device, in: sc.patchDevicePopups[0])
        await assertRouted(rig, "back on the device")
    }

    /// A patch another client removed while its row is still drawn (a name holds the caret): Remove
    /// on it says nothing about an id and the row goes; Edit opens nothing.
    func testRemoveOnAPatchThatIsAlreadyGoneDrawsItAwayAndNamesNoId() async throws {
        let (rig, sc) = try await open()
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchNameFields.count == 2 }
        let other = try XCTUnwrap(rig.store.model?.patches.last?.id)
        XCTAssertTrue(sc.window?.makeFirstResponder(sc.patchNameFields[0]) == true)
        let removal = Command(.object(["type": .string("remove_patch"), "id": .string(other.raw)]))
        let removed = await rig.store.send(command: removal)
        guard case .success = removed else { return XCTFail("remove") }
        XCTAssertEqual(sc.patchNameFields.count, 2, "still drawn")
        sc.patchEditButtons[1].performClick(nil)
        XCTAssertNil(sc.patchEditors[other], "Edit opens no editor for a patch that is gone")
        sc.patchRemoveButtons[1].performClick(nil)
        await assertEventually("the row goes") { sc.patchNameFields.last?.isHiddenOrHasHiddenAncestor == true }
        XCTAssertNotNil(sc.patchNameFields[0].currentEditor(), "the caret stays")
        sc.window?.makeFirstResponder(nil)
        await assertEventually { sc.patchNameFields.count == 1 }
        XCTAssertNil(sc.model.message, "no refusal naming an id: \(sc.model.message ?? "")")
    }

    /// Checklist: a different device is picked in a row while no cue plays → the next cue on that
    /// patch is heard on that device; no restart notice is shown. The virtual output is the only
    /// device, so the patch starts on none and is put on it.
    func testADevicePickedInARowPlaysTheNextCueThereWithNoRestartNotice() async throws {
        let (rig, sc) = try await open(edit: sounding())
        try pick(loc("settings.audio.noDevice"), in: sc.patchDevicePopups[0])
        await assertEventually { sc.patchProblemLabels.first?.stringValue == loc("settings.audio.problem.unmapped") }
        let before = try await mapping(rig)
        XCTAssertNil(before)

        try pick(device, in: sc.patchDevicePopups[0])
        await assertEventually { sc.patchProblemLabels.first?.stringValue == "" }
        XCTAssertEqual(sc.patchDevicePopups.first?.titleOfSelectedItem, device)
        let after = try await mapping(rig)
        XCTAssertEqual(after, PatchMapping(device: device, channels: [0, 1]))
        await assertEventually { sc.patchProblemLabels.first?.stringValue == "" }
        XCTAssertTrue(try XCTUnwrap(sc.patchGrid.cell(for: sc.patchProblemLabels[0])?.row).isHidden)

        let meter = MeterView()
        meter.bank = rig.store.meters  // a meter on screen, as the editor's: the bank keeps peaks
        meter.source = .output(patch)
        let shipped = MeterView.defaultWindowIsCovered
        MeterView.defaultWindowIsCovered = { _, _ in false }
        addTeardownBlock { @MainActor in MeterView.defaultWindowIsCovered = shipped }
        sc.window?.contentView?.addSubview(meter)
        guard case .success = await rig.store.transport(.start(cue: intro)) else { return XCTFail("start") }
        let heard = try await peak(rig, channel: 0)
        XCTAssertGreaterThan(heard, 0.05, "the next cue is heard on the device")
        XCTAssertFalse(
            texts(sc.window?.contentView).contains { $0.contains(loc("settings.audio.restartNeeded")) },
            "no restart notice")
        meter.removeFromSuperview()
    }

    /// #666 checklist: with the second virtual device plugged in, it is picked in a patch's row → a
    /// cue on that patch is heard on the second device and not on the first. A second patch, left on
    /// the first device, meters what that device plays.
    func testTheSecondDevicePickedForAPatchPlaysItsCueThereAndNotOnTheFirst() async throws {
        let second = TestEngine.deviceNames[1]
        guard case .success = await engine.request(.restoreDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("plug in the second device")
        }
        try await engine.advance(seconds: 2)  // a device-list read sees it
        let (rig, sc) = try await open(edit: sounding())
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchNameFields.count == 2 }
        let other = try XCTUnwrap(rig.store.model?.patches.first { $0.id != patch }?.id)
        await assertEventually("the new patch is on the first device") {
            sc.patchDevicePopups.last?.titleOfSelectedItem == self.device
        }
        let popup = try XCTUnwrap(sc.patchDevicePopups.first)
        XCTAssertEqual(
            popup.itemArray.filter { !$0.isSeparatorItem }.map(\.title),
            [
                loc("settings.audio.noDevice"), String(format: loc("settings.audio.systemOutput"), device), device,
                second,
            ])

        try pick(second, in: popup)
        await assertEventually("the engine took it") { sc.model.patches.first?.mapping?.device == second }
        await assertEventually("the row shows the second device") {
            sc.patchDevicePopups.first?.titleOfSelectedItem == second
        }
        let stored = try await mapping(rig)
        XCTAssertEqual(stored, PatchMapping(device: second, channels: [0, 1]))
        try await rig.advance(0.5)  // the second device opens
        await assertEventually("no problem on the row") { sc.patchProblemLabels.first?.stringValue == "" }

        guard case .success = await rig.store.transport(.start(cue: intro)) else { return XCTFail("start") }
        try await rig.advance(0.5)
        rig.wire.resetDevicePeaks()
        for _ in 0..<5 { try await rig.advance(0.1) }
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running)
        let onSecond = rig.wire.devicePeaks[patch] ?? []
        XCTAssertGreaterThan(onSecond.max() ?? 0, 0.05, "heard on the second device")
        XCTAssertEqual(rig.wire.devicePeaks[other], [0, 0], "nothing on the first device")
    }

    /// #685 checklist: the device pop-up of a patch lists a system-output entry first (after none,
    /// as QLab 5 lists it), named with the Mac's current output device; choosing it plays the
    /// patch's cues on that device, and the row and the patch editor show the choice.
    func testTheDevicePopUpListsASystemOutputEntryFirstAndChoosingItPlaysThePatchsCuesOnTheMacsCurrentOutputDevice()
        async throws
    {
        let (rig, sc) = try await open(edit: sounding())
        let system = String(format: loc("settings.audio.systemOutput"), device)
        let popup = try XCTUnwrap(sc.patchDevicePopups.first)
        let titles = popup.itemArray.filter { !$0.isSeparatorItem }.map(\.title)
        XCTAssertEqual(titles, [loc("settings.audio.noDevice"), system, device])
        XCTAssertEqual(popup.itemArray.filter { !$0.isSeparatorItem && $0.isEnabled }.count, 3)

        try pick(system, in: popup)
        await assertEventually("the engine took it") { sc.model.patches.first?.mapping?.system == true }
        await assertEventually("the row shows the system output") {
            sc.patchDevicePopups.first?.titleOfSelectedItem == system
        }
        let stored = try await mapping(rig)
        XCTAssertEqual(stored, PatchMapping.systemOutput(channels: [0, 1]))
        XCTAssertEqual(stored?.device, "")
        XCTAssertEqual(sc.patchProblemLabels.first?.stringValue, "")
        let editor = try await edit(in: sc)
        XCTAssertEqual(editor.devicePopup.titleOfSelectedItem, system)
        // The routing matrix is the device's: the system output is that device now.
        XCTAssertEqual(editor.matrix.deviceOutputs, 2)

        let meter = MeterView()
        meter.bank = rig.store.meters
        meter.source = .output(patch)
        let shipped = MeterView.defaultWindowIsCovered
        MeterView.defaultWindowIsCovered = { _, _ in false }
        addTeardownBlock { @MainActor in MeterView.defaultWindowIsCovered = shipped }
        sc.window?.contentView?.addSubview(meter)
        guard case .success = await rig.store.transport(.start(cue: intro)) else { return XCTFail("start") }
        let heard = try await peak(rig, channel: 0)
        XCTAssertGreaterThan(heard, 0.05, "the cue is heard on the Mac's output device")
        meter.removeFromSuperview()

        // Picking it again changes nothing; picking the device by name leaves the system output.
        func sets() -> Int {
            requests(rig).filter { if case .setPatchMapping = $0 { return true } else { return false } }.count
        }
        let sent = sets()
        try pick(system, in: sc.patchDevicePopups[0])
        try await rig.advance(0.2)
        XCTAssertEqual(sets(), sent, "the same choice again sends nothing")
        try pick(device, in: sc.patchDevicePopups[0])
        await assertEventually { sc.model.patches.first?.mapping?.system == false }
        XCTAssertEqual(sc.patchDevicePopups.first?.titleOfSelectedItem, device)
        let named = try await mapping(rig)
        XCTAssertEqual(named, PatchMapping(device: device, channels: [0, 1]))

        // With no output device on the Mac any more, the choice says so and the row why.
        try pick(system, in: sc.patchDevicePopups[0])
        await assertEventually { sc.model.patches.first?.mapping?.system == true }
        try await loseDevice(rig)
        await assertEventually("the row says the Mac has no output") {
            sc.patchDevicePopups.first?.titleOfSelectedItem == loc("settings.audio.systemOutputNone")
                && sc.patchProblemLabels.first?.stringValue == loc("settings.audio.systemOutputMissing")
        }
    }

    /// A device with fewer outputs than the patch's cue outputs is picked anyway: cue outputs 1 and
    /// 2 go to its two outputs and the third has none of its own (as QLab routes it); no problem is
    /// shown and the patch's cues play.
    func testADeviceWithFewerOutputsThanThePatchTakesItsFirstOutputs() async throws {
        let (rig, sc) = try await open { show in
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                guard var patches = ws["patches"]?.arrayValue, var outputs = patches.first?["outputs"]?.arrayValue,
                    let first = outputs.first
                else { return XCTFail("the demo show has no patch") }
                outputs.append(first)
                patches[0].set("outputs", .array(outputs))
                ws.set("patches", .array(patches))
            }
        }
        await sc.model.setMapping(try XCTUnwrap(sc.model.patches.first), device: nil)
        let row = try XCTUnwrap(sc.model.patches.first)
        XCTAssertEqual(row.outputCount, 3)
        await sc.model.setMapping(row, device: device)
        let mapped = try await mapping(rig)
        XCTAssertEqual(mapped, PatchMapping(device: device, channels: [0, 1]))
        XCTAssertNil(sc.model.message)
        let again = try XCTUnwrap(sc.model.patches.first)
        XCTAssertNil(sc.model.problem(of: again), "no problem shown")
    }

    /// Checklist (ui-qa D1): a show whose patch has 8 cue outputs, opened where the device has 2
    /// and nothing is stored for it, opens on that device: no problem in the editor, and GO plays
    /// the patch's first two cue outputs.
    func testAnEightOutputPatchOnATwoOutputDeviceOpensOnTheDeviceAndPlays() async throws {
        let (rig, sc) = try await open { show in
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                guard var patches = ws["patches"]?.arrayValue, let first = patches.first?["outputs"]?.arrayValue?.first
                else { return XCTFail("the demo show has no patch") }
                patches[0].set("outputs", .array(Array(repeating: first, count: 8)))
                ws.set("patches", .array(patches))
            }
            try self.sounding()(show)
        }
        let editor = try await edit(in: sc)
        await assertEventually { editor.devicePopup.titleOfSelectedItem == self.device }
        XCTAssertEqual(editor.problemLabel.stringValue, "")
        XCTAssertEqual(editor.matrix.rowLabels.count, 8)
        XCTAssertEqual(drawnLevels(editor)[0], [0, nil])
        XCTAssertEqual(drawnLevels(editor)[2], [nil, nil], "cue output 3 has no device output")
        guard case .success = await rig.store.transport(.start(cue: intro)) else { return XCTFail("start") }
        try await rig.advance(1)
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running)
        let one = try await peak(rig, channel: 0)
        let two = try await peak(rig, channel: 1)
        XCTAssertGreaterThan(one, 0.01, "cue output 1 is heard")
        XCTAssertGreaterThan(two, 0.01, "cue output 2 is heard")
    }

    func testPickingTheDeviceAPatchAlreadyUsesKeepsItsRouting() async throws {
        let (rig, sc) = try await open()
        await sc.model.setMapping(try XCTUnwrap(sc.model.patches.first), device: device, channels: [0, 0])
        func mappingsSent() -> Int {
            requests(rig).filter { if case .setPatchMapping = $0 { return true } else { return false } }.count
        }
        let sentBefore = mappingsSent()
        try pick(device, in: sc.patchDevicePopups[0])
        await settle()
        let kept = try await mapping(rig)
        XCTAssertEqual(kept, PatchMapping(device: device, channels: [0, 0]))
        XCTAssertEqual(mappingsSent(), sentBefore, "the same device again sends no mapping")
    }

    /// The device was unplugged since the window read the list: the engine refuses the mapping.
    func testARefusedMappingShowsTheEnginesReasonAndKeepsTheOldOne() async throws {
        let (rig, sc) = try await open()
        let before = try await mapping(rig)
        try await loseDevice(rig)
        await sc.model.setMapping(try XCTUnwrap(sc.model.patches.first), device: device, channels: [1, 0])
        sc.render()
        XCTAssertTrue(sc.messageLabel.stringValue.contains(device), sc.messageLabel.stringValue)
        let after = try await mapping(rig)
        XCTAssertEqual(after, before, "the old mapping stays")
    }

    func testAnUnchangedStatusRebuildsNothing() async throws {
        let (rig, sc) = try await open()
        try await status(rig)
        await settle()
        let drawn = sc.renderCount
        try await rig.advance(3)  // three more statuses, the same device in the same state
        await settle()
        XCTAssertEqual(sc.renderCount, drawn, "same device, same state: nothing to redraw")
        try await loseDevice(rig)
        await assertEventually { sc.renderCount > drawn }
    }

    /// #449: a menu that began tracking while the window was closed (its end never heard) does not
    /// freeze the controls once the window is shown again.
    func testAMenuOpenedWhileTheWindowWasClosedDoesNotFreezeItWhenReopened() async throws {
        let (rig, sc) = try await open()
        try await status(rig)
        await settle()
        sc.close()
        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: NSMenu())
        sc.showWindow(nil)
        await settle()
        let drawn = sc.renderCount
        try await loseDevice(rig)
        await assertEventually("the reopened window rebuilds") { sc.renderCount > drawn }
        sc.close()
    }

    /// A popup's menu open on the shown window holds the rebuild until it closes.
    func testAMenuOpenOnTheShownWindowHoldsTheRebuildUntilItCloses() async throws {
        let (rig, sc) = try await open()
        try await status(rig)
        await settle()
        let drawn = sc.renderCount
        let menu = NSMenu()
        NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: menu)
        try await loseDevice(rig)
        await settle()
        XCTAssertEqual(sc.renderCount, drawn, "no rebuild under an open menu")
        NotificationCenter.default.post(name: NSMenu.didEndTrackingNotification, object: menu)
        await assertEventually("it rebuilds once the menu closes") { sc.renderCount > drawn }
        sc.close()
    }

    // MARK: The patch editor

    /// The editor's pages at the least size: the device-output note wraps inside the page, the routing
    /// grid's left pane ends with its last row, the two output pages title their rows alike at the same step,
    /// the cue-output name fields widen with the page, and a muted output's button is red.
    func testTheEditorPagesFitAtTheLeastSizeAndTitleTheirRowsAlike() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        let ew = try XCTUnwrap(editor.window)
        ew.setContentSize(PatchEditorWindowController.minSize)
        editor.tabs.selectTabViewItem(withIdentifier: "deviceOutputs")
        ew.contentView?.layoutSubtreeIfNeeded()
        editor.deviceOutputsNote.stringValue = String(repeating: "This device has 2 outputs: the routing. ", count: 3)
        ew.contentView?.layoutSubtreeIfNeeded()
        let page = try XCTUnwrap(editor.deviceOutputsNote.enclosingScrollView?.contentView)
        let note = editor.deviceOutputsNote.convert(editor.deviceOutputsNote.bounds, to: page)
        XCTAssertGreaterThan(note.width, page.bounds.width - 40, "the note takes the page's width")
        XCTAssertLessThanOrEqual(note.maxX, page.bounds.width)
        let needs = try XCTUnwrap(editor.deviceOutputsNote.cell).cellSize(
            forBounds: NSRect(x: 0, y: 0, width: note.width, height: 10_000))
        XCTAssertGreaterThanOrEqual(note.height, needs.height - 1, "no line of the note is cut")
        let t = editor.deviceTitles.map { $0.convert($0.bounds, to: page) }
        XCTAssertEqual(t.count, 2)
        let step = PatchOutputRowView.height + PatchOutputRowsView.gap
        XCTAssertEqual(abs(t[1].minY - t[0].minY), step, accuracy: 0.5)
        editor.tabs.selectTabViewItem(withIdentifier: "cueOutputs")
        ew.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(editor.outputTitles.map(\.stringValue), ["Cue output 1:", "Cue output 2:"])
        XCTAssertEqual(editor.cueRows.rows[1].frame.minY - editor.cueRows.rows[0].frame.minY, step, accuracy: 0.5)
        XCTAssertEqual(editor.outputTitles[0].frame.width, editor.deviceTitles[0].frame.width)
        let small = editor.outputNameFields[0].frame.width
        ew.setContentSize(NSSize(width: 900, height: 600))
        ew.contentView?.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(editor.outputNameFields[0].frame.width, small + 60, "names widen with the page")
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        ew.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(
            editor.matrixRows.frame.height, CGFloat(editor.matrix.rowLabels.count) * PatchRoutingView.rowH)
        editor.deviceMutes[0].performClick(nil)
        await assertEventually { editor.deviceMutes[0].layer?.backgroundColor != nil }
        XCTAssertFalse(editor.deviceMutes[0].isBordered, "muted: a red fill in place of the bezel")
        XCTAssertNil(editor.deviceMutes[1].layer?.backgroundColor)
        XCTAssertTrue(editor.deviceMutes[1].isBordered)
        editor.close()
    }

    /// Checklist A6: each device output's strip has an S beside its M. Pressing S solos that output
    /// (drawn yellow, saved in the patch, so the engine plays only the soloed outputs); pressing it
    /// again takes the solo off. What the engine does with a solo is tested in its routing tests.
    func testEachDeviceOutputHasASoloButtonBesideMute() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        defer { editor.close() }
        let ew = try XCTUnwrap(editor.window)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        ew.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(editor.deviceSolos.count, editor.deviceMutes.count)
        XCTAssertEqual(editor.deviceSolos.map(\.title), Array(repeating: "S", count: editor.deviceSolos.count))
        editor.deviceSolos[0].performClick(nil)
        await assertEventually("S is drawn on, M is not") {
            editor.deviceSolos[0].layer?.backgroundColor != nil && editor.deviceMutes[0].layer?.backgroundColor == nil
        }
        XCTAssertFalse(editor.deviceSolos[0].isBordered, "soloed: a yellow fill in place of the bezel")
        XCTAssertNil(editor.deviceSolos[1].layer?.backgroundColor)
        XCTAssertTrue(editor.deviceSolos[1].isBordered)
        editor.deviceSolos[0].performClick(nil)
        await assertEventually("the solo is off") { editor.deviceSolos[0].layer?.backgroundColor == nil }
        XCTAssertTrue(editor.deviceSolos[0].isBordered)
    }

    /// Every view under `root`, hidden or not.
    private func allViews(_ root: NSView) -> [NSView] { [root] + root.subviews.flatMap(allViews) }

    /// The page of a tab as the editor lays it out.
    private func page(_ id: String, of editor: PatchEditorWindowController) throws -> NSView {
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        let item = editor.tabs.tabViewItem(at: editor.tabs.indexOfTabViewItem(withIdentifier: id))
        return try XCTUnwrap(item.view)
    }

    /// Checklist (device outputs page, reference shot window.audio-output-patch-editor.device-outputs):
    /// the page is a titled row per device output with its effects, and nothing of the routing: no mute, no
    /// "From" text, no slider, no field, however the routing is set (a muted and a lowered output are the
    /// routing tab's).
    func testThePatchEditorsDeviceOutputsPageHasTheTitledRowsAndTheirEffectsAlone() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        // Routing that once drew extras on this page: a mute and a lowered level.
        guard
            case .success = await rig.store.send(
                command: .setPatchDeviceOutputMute(patch, deviceOutput: 1, mute: true))
        else { return XCTFail("mute") }
        guard
            case .success = await rig.store.send(
                command: .setPatchDeviceOutputLevel(patch, deviceOutput: 0, db: -6))
        else { return XCTFail("level") }
        await assertEventually { editor.matrix.routing.deviceOutput(1).mute }
        editor.tabs.selectTabViewItem(withIdentifier: "deviceOutputs")
        editor.render()
        let page = try page("deviceOutputs", of: editor)
        let views = allViews(page)
        let controls = views.filter { $0 is NSControl && !($0 is NSTextField) && !($0 is NSScroller) }
        let popups = editor.deviceRows.rows.compactMap(\.controls).flatMap { [$0.add.popup, $0.channels] }
        XCTAssertEqual(popups.count, 4)
        XCTAssertTrue(
            controls.allSatisfy { c in popups.contains { $0 === c } }, "\(controls.map { Swift.type(of: $0) })")
        let texts = views.compactMap { $0 as? NSTextField }.filter { !$0.isHiddenOrHasHiddenAncestor }
        XCTAssertEqual(
            Set(texts.map(\.stringValue)), ["Device output 1:", "Device output 2:", loc("effect.none.output")])
        XCTAssertTrue(texts.allSatisfy { !$0.isEditable && !$0.stringValue.contains("From") })
        XCTAssertEqual(editor.deviceTitles.count, 2)
        editor.close()
    }

    /// Checklist (routing page, reference shot window.audio-output-patch-editor.patch-routing): the
    /// main strip over the input boxes has a fader and a level box and no mute; each device output's
    /// strip has fader, mute and level box centred over its crosspoint column, its box exactly as wide
    /// and as far across as the crosspoints under it; all boxes one width, levels centred, row labels
    /// right-aligned beside their boxes; a cue output's row is its label, one level box and nothing else, with no blank box beside it while
    /// no cue sounds.
    func testThePatchEditorsRoutingPageHasNoStrayBoxAndItsColumnsAndLabelsLineUp() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        editor.render()
        _ = try page("routing", of: editor)
        await assertEventually { editor.deviceFields.count == 2 && editor.outputFields.count == 2 }
        // The header's views are the strips and nothing more: four per device output (fader, M, S, box).
        let header = editor.matrixHeader.subviews
        XCTAssertEqual(header.count, 8, "\(header.map { Swift.type(of: $0) })")
        XCTAssertEqual(editor.matrixCorner.subviews.count, 2, "the main strip: fader and level box, no mute")
        // The rows: one level box per cue output and the (silent) meter.
        XCTAssertEqual(editor.matrixRows.subviews.count, editor.outputFields.count + 1)
        XCTAssertTrue(
            editor.matrixRows.subviews.allSatisfy { v in v === editor.meter || editor.outputFields.contains { $0 === v }
            })
        XCTAssertFalse(editor.meter.drawsIdleTrack, "no blank box where the meter would be")
        // Across: each strip is centred on its crosspoint column, its level box lined up with the
        // boxes under it, and the main strip's box over the input boxes.
        for d in 0..<2 {
            let column = PatchRoutingView.stripMidX(column: d)
            let box = editor.matrix.boxRect(row: 0, column: d)
            XCTAssertEqual(
                editor.deviceFields[d].frame.minX, box.minX, accuracy: 0.5, "level box \(d + 1) over its boxes")
            XCTAssertEqual(editor.deviceFields[d].frame.width, box.width, accuracy: 0.5)
            XCTAssertEqual(editor.deviceFaders[d].frame.midX, column, accuracy: 0.5)
            // M and S side by side, centred together on the column, S on the right.
            XCTAssertEqual(
                editor.deviceMutes[d].frame.union(editor.deviceSolos[d].frame).midX, column, accuracy: 0.5)
            XCTAssertLessThanOrEqual(editor.deviceMutes[d].frame.maxX, editor.deviceSolos[d].frame.minX)
            XCTAssertEqual(editor.deviceSolos[d].frame.minY, editor.deviceMutes[d].frame.minY)
            // Top to bottom: fader, mute, level box, none overlapping.
            XCTAssertLessThanOrEqual(editor.deviceFaders[d].frame.maxY, editor.deviceMutes[d].frame.minY)
            XCTAssertLessThanOrEqual(editor.deviceMutes[d].frame.maxY, editor.deviceFields[d].frame.minY)
        }
        XCTAssertEqual(
            editor.deviceFields[1].frame.minX - editor.deviceFields[0].frame.minX, PatchRoutingView.cellW)
        XCTAssertEqual(editor.mainField.frame.minX, editor.outputFields[0].frame.minX, accuracy: 0.5)
        XCTAssertEqual(editor.mainFader.frame.midX, editor.mainField.frame.midX, accuracy: 0.5)
        // One box width, as the shot has (its main, input and crosspoint boxes are all 38 to 39 points
        // wide, 43 to 44 apart): the old page had 54 for the inputs and main and 42 for the rest.
        let widths =
            [editor.mainField.frame.width] + editor.outputFields.map(\.frame.width)
            + editor.deviceFields.map(\.frame.width) + [editor.matrix.boxRect(row: 0, column: 0).width]
        for w in widths { XCTAssertEqual(w, 39, accuracy: 1, "\(widths)") }
        XCTAssertEqual(PatchRoutingView.cellW, 43, accuracy: 1, "the shot's columns are 43 to 44 apart")
        // The levels are centred in their boxes, as the shot's are.
        let fields = [editor.mainField] + editor.outputFields + editor.deviceFields
        XCTAssertTrue(
            (fields + [editor.crosspointField]).allSatisfy { $0.alignment == .center }, "centred levels")
        // The longest level text drawn ("-119.9") still shows whole in a box this wide.
        for text in ["-119.9", "-inf", "-59.9", "+12.0"] {
            for f in fields {
                f.stringValue = text
                let need = try XCTUnwrap(f.cell).cellSize(forBounds: NSRect(x: 0, y: 0, width: 1000, height: 100)).width
                XCTAssertLessThanOrEqual(need, f.frame.width, "\(text) fits whole in a level box")
            }
        }
        // A row's label is right-aligned and ends close to its level box (the shot's numbers do), not
        // at the left edge of the pane.
        XCTAssertEqual(PatchRoutingView.rowLabelStyle.alignment, .right)
        let label = PatchRoutingView.rowLabelRect(y: 0)
        XCTAssertLessThanOrEqual(editor.outputFields[0].frame.minX - label.maxX, 12, "label ends beside its box")
        XCTAssertGreaterThanOrEqual(editor.outputFields[0].frame.minX, label.maxX)
        // The level box sits clear of where the meter goes (its own column between the boxes and the
        // crosspoints, drawn only while sound plays).
        XCTAssertLessThanOrEqual(editor.outputFields[0].frame.maxX, editor.matrix.meterRect(rows: 2).minX)
        // Down: the rows' boxes sit on the grid's rows.
        for row in 0..<2 {
            XCTAssertEqual(
                editor.outputFields[row].frame.midY + PatchRoutingView.headerH,
                editor.matrix.boxRect(row: row, column: 0).midY, accuracy: 0.5,
                "row \(row + 1)'s level box on its crosspoints")
        }
        editor.close()
    }

    /// A level box being edited keeps its text where it rests (centred in the box), a long value
    /// stays on one line inside the box, and the box with the keyboard is marked: over an empty
    /// crosspoint too, where the box covers the matrix's own selection outline.
    func testALevelBoxBeingEditedKeepsItsTextCentredOnOneLineAndIsMarked() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        editor.render()
        let window = try XCTUnwrap(editor.window)
        window.contentView?.layoutSubtreeIfNeeded()
        await assertEventually { editor.outputFields.count == 2 }
        editor.beginTyping(row: 0, column: 1)  // an empty crosspoint
        let boxes = [editor.crosspointField, editor.outputFields[0], editor.mainField, editor.deviceFields[0]]
            .compactMap { $0 as? LevelBoxField }
        XCTAssertEqual(boxes.count, 4, "every level box is a LevelBoxField")
        for box in boxes {
            XCTAssertTrue(window.makeFirstResponder(box))
            let text = try XCTUnwrap(box.currentEditor() as? NSTextView)
            let layout = try XCTUnwrap(text.layoutManager)
            XCTAssertTrue(box.hasFocusMark, "the box with the keyboard is marked")
            XCTAssertEqual(box.layer?.borderWidth, 2)
            let rest = box.convert(box.bounds, to: nil)
            text.string = "-0.5"
            let line = layout.lineFragmentUsedRect(forGlyphAt: 0, effectiveRange: nil)
            XCTAssertEqual(text.convert(line, to: nil).midY, rest.midY, accuracy: 1.5, "text in the middle of the box")
            // A long value stays on one line and does not spill out of the box.
            text.string = "-119.99999999999999999"
            var lines = 0
            var glyph = 0
            while glyph < layout.numberOfGlyphs {
                var range = NSRange()
                layout.lineFragmentRect(forGlyphAt: glyph, effectiveRange: &range)
                lines += 1
                glyph = NSMaxRange(range)
            }
            XCTAssertEqual(lines, 1, "one line")
            // It scrolls inside the box (clipped to it) and starts where the box does.
            let frame = text.convert(text.bounds, to: nil)
            XCTAssertEqual(box.layer?.masksToBounds, true, "clipped to the box")
            XCTAssertGreaterThanOrEqual(frame.minX, rest.minX - 1)
            XCTAssertLessThanOrEqual(frame.height, rest.height + 1)
        }
        _ = window.makeFirstResponder(nil)
        XCTAssertFalse(editor.mainField.hasFocusMark, "the mark goes with the keyboard")
        // Given the keyboard by a click (which selects its text), it is marked as well.
        editor.mainField.selectText(nil)
        XCTAssertTrue(editor.mainField.hasFocusMark, "marked when a click begins the edit")
        _ = window.makeFirstResponder(nil)
        XCTAssertFalse(editor.mainField.hasFocusMark)
        editor.close()
    }

    /// Esc from an empty crosspoint's box: the box (and its own focus border) is gone; the outline
    /// that remains over that crosspoint is the matrix's own selection (drawn since before the level
    /// boxes were redrawn), which stays until another box is chosen.
    func testEscFromAnEmptyCrosspointRemovesTheBoxAndItsBorderAndLeavesTheMatrixSelection() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        editor.render()
        await assertEventually { editor.outputFields.count == 2 }
        editor.matrix.selected = (0, 1)  // the double-click that opens the box selects it
        editor.beginTyping(row: 0, column: 1)
        XCTAssertFalse(editor.crosspointField.isHidden)
        XCTAssertTrue(editor.crosspointField.hasFocusMark)
        let text = try XCTUnwrap(editor.crosspointField.currentEditor() as? NSTextView)
        // As Esc does: the text view runs the cancel command, which asks its delegate.
        text.doCommand(by: #selector(NSResponder.cancelOperation(_:)))
        XCTAssertTrue(editor.crosspointField.isHidden, "the box is gone")
        XCTAssertFalse(editor.crosspointField.hasFocusMark, "and with it its focus border")
        XCTAssertEqual(editor.crosspointField.layer?.borderWidth, 0.5)
        // The matrix still marks the crosspoint it had selected; editing another box does not change it.
        XCTAssertEqual(editor.matrix.selected?.row, 0)
        XCTAssertEqual(editor.matrix.selected?.column, 1)
        XCTAssertTrue(editor.window?.makeFirstResponder(editor.outputFields[0]) ?? false)
        XCTAssertEqual(editor.matrix.selected?.column, 1, "the selection is the matrix's, not the field's")
        editor.close()
    }

    /// Device Outputs with 24 outputs at the least window: the page is a scroll view (its scroller
    /// shows while scrolling, as the system's do), and every row is reachable: scrolled to the end,
    /// the last row is wholly in view.
    func testTwentyFourDeviceOutputsAtTheLeastWindowAllScrollIntoView() async throws {
        let (_, sc) = try await open(edit: routedFar(to: 24))
        let editor = try await edit(in: sc)
        let window = try XCTUnwrap(editor.window)
        window.setContentSize(PatchEditorWindowController.minSize)
        editor.tabs.selectTabViewItem(withIdentifier: "deviceOutputs")
        await assertEventually { editor.deviceTitles.count == 24 }
        window.contentView?.layoutSubtreeIfNeeded()
        let scroll = try XCTUnwrap(editor.deviceTitles[0].enclosingScrollView)
        XCTAssertTrue(scroll.hasVerticalScroller, "it scrolls")
        let clip = scroll.contentView
        let document = try XCTUnwrap(scroll.documentView)
        XCTAssertGreaterThan(document.frame.height, clip.bounds.height, "more rows than fit")
        let last = try XCTUnwrap(editor.deviceTitles.last)
        XCTAssertFalse(clip.bounds.contains(last.convert(last.bounds, to: clip)), "the last row starts out of view")
        clip.scroll(to: NSPoint(x: 0, y: document.frame.height - clip.bounds.height))
        scroll.reflectScrolledClipView(clip)
        window.contentView?.layoutSubtreeIfNeeded()
        let frame = last.convert(last.bounds, to: clip)
        XCTAssertTrue(
            clip.bounds.insetBy(dx: -0.5, dy: -0.5).contains(frame), "scrolled to the end it is wholly in view")
        editor.close()
    }

    /// Checklist: Edit on a row → a patch editor window with the patch name, the cue-output count and
    /// the device at the top, and tabs for cue-output names, the routing matrix (cue outputs down,
    /// device outputs across, a main level) and device outputs.
    func testEditOnARowOpensTheEditorWithNameCountDeviceAndThreeTabs() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        XCTAssertTrue(editor.window?.isVisible == true)
        XCTAssertEqual(editor.patchID, patch)
        XCTAssertEqual(editor.nameField.stringValue, "Main")
        XCTAssertEqual(editor.countField.stringValue, "2")
        XCTAssertEqual(editor.devicePopup.titleOfSelectedItem, device)
        XCTAssertEqual(
            editor.tabs.tabViewItems.map(\.label),
            [loc("patchEditor.tab.cueOutputs"), loc("patchEditor.tab.routing"), loc("patchEditor.tab.deviceOutputs")])
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        let top = [editor.nameField, editor.countField, editor.devicePopup].map { $0.convert($0.bounds, to: nil) }
        let tabsTop = editor.tabs.convert(editor.tabs.bounds, to: nil).maxY
        XCTAssertTrue(top.allSatisfy { $0.minY >= tabsTop }, "the three controls are above the tabs")

        // Cue outputs tab: a name box per cue output.
        XCTAssertEqual(editor.outputNameFields.count, 2)
        XCTAssertEqual(editor.outputNameFields.map(\.placeholderString), ["1", "2"])
        // Routing: a main level, cue outputs down, device outputs across; each routed to its own number.
        XCTAssertEqual(editor.mainField.stringValue, "0.0")
        XCTAssertEqual(editor.matrix.rowLabels, ["1", "2"])
        XCTAssertEqual(editor.matrix.deviceOutputs, 2)
        XCTAssertEqual(drawnLevels(editor), [[0, nil], [nil, 0]])
        XCTAssertEqual(editor.outputFields.map(\.stringValue), ["0.0", "0.0"])
        // A strip over each device output's column: fader, mute toggle and level box.
        XCTAssertEqual(editor.deviceFields.map(\.stringValue), ["0.0", "0.0"])
        XCTAssertEqual(editor.deviceFaders.count, 2)
        XCTAssertEqual(editor.deviceMutes.map(\.state), [.off, .off])
        // Device outputs page: one row per output, nothing that is on the strips.
        XCTAssertEqual(editor.deviceTitles.map(\.stringValue), ["Device output 1:", "Device output 2:"])
        XCTAssertEqual(editor.problemLabel.stringValue, "")

        // A second Edit brings the same editor forward.
        sc.patchEditButtons[0].performClick(nil)
        XCTAssertTrue(sc.patchEditor === editor)
        editor.close()
    }

    /// Checklist: a cue output is renamed in the editor → that name is drawn under its fader on the
    /// Levels tab of a cue on that patch.
    func testARenamedCueOutputIsDrawnUnderItsFaderOnTheLevelsTab() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "cueOutputs")
        try type("Sub", into: editor.outputNameFields[1])
        await assertEventually { sc.model.outputNames(of: self.patch) == ["", "Sub"] }
        await assertEventually { editor.matrix.rowLabels == ["1", "2  Sub"] }

        let wc = WorkspaceWindowController(store: rig.store)
        wc.inspector.setSelection([intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        await settle()
        let matrix = wc.inspector.audioLevels.matrix
        XCTAssertEqual(matrix.outputCount, 2)
        XCTAssertEqual([matrix.columnLabel(0), matrix.columnLabel(1)], ["1", "Sub"], "what is drawn under the faders")

        // Undone, the number is back.
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually { wc.inspector.audioLevels.matrix.columnLabel(1) == "2" }
        // An over-long name is refused with the engine's reason; the old one stays.
        try type(String(repeating: "x", count: 1025), into: editor.outputNameFields[0])
        await assertEventually { !editor.messageLabel.stringValue.isEmpty }
        await assertEventually { editor.outputNameFields[0].stringValue == "" }
        XCTAssertEqual(sc.model.outputNames(of: patch), ["", ""])
    }

    /// Checklist: the cue-output count is changed in the editor → the Levels tab of a cue on that
    /// patch shows that many outputs.
    func testAChangedCueOutputCountShowsThatManyOutputsOnTheLevelsTab() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        try type("1", into: editor.countField)
        await assertEventually { editor.outputFields.count == 1 }
        await editor.editing?.value
        try type("4", into: editor.countField)
        await editor.editing?.value
        await assertEventually("4 outputs (\(editor.messageLabel.stringValue))") { editor.outputFields.count == 4 }
        XCTAssertEqual(editor.outputNameFields.count, 4)
        XCTAssertEqual(editor.matrix.rowLabels.count, 4)
        // The routing on this machine follows: the kept outputs where they were, the new ones (the
        // device has only two) with no device output of their own (Q515).
        let mapped = try await mapping(rig)
        XCTAssertEqual(mapped, PatchMapping(device: device, channels: [0, 1]))
        XCTAssertEqual(editor.problemLabel.stringValue, "", "the patch still plays")

        let wc = WorkspaceWindowController(store: rig.store)
        wc.inspector.setSelection([intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        await settle()
        XCTAssertEqual(wc.inspector.audioLevels.matrix.outputCount, 4)
        XCTAssertEqual(wc.inspector.audioLevels.faders.count, 5, "the main fader and four outputs")
    }

    /// The count changed in the editor, then undone (Edit > Undo): the patch keeps playing on this
    /// machine; its row shows no warning and the next cue on it starts and is heard.
    func testACountChangeThenUndoLeavesThePatchPlaying() async throws {
        let shipped = MeterView.defaultWindowIsCovered
        MeterView.defaultWindowIsCovered = { _, _ in false }
        addTeardownBlock { @MainActor in MeterView.defaultWindowIsCovered = shipped }
        let (rig, sc) = try await open(edit: sounding())
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        editor.meter.updateLive()
        try type("3", into: editor.countField)
        await editor.editing?.value
        await assertEventually { editor.outputFields.count == 3 }
        let commandsSent = commands(rig).filter { $0["type"]?.stringValue == "set_patch_property" }.count
        XCTAssertEqual(commandsSent, 1, "one request")
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually { editor.outputFields.count == 2 }
        await assertEventually("the row shows no warning") { sc.patchProblemLabels.first?.stringValue == "" }
        let mapped = try await mapping(rig)
        XCTAssertEqual(mapped, PatchMapping(device: device, channels: [0, 1]))
        guard case .success = await rig.store.transport(.start(cue: intro)) else { return XCTFail("start") }
        let heard = try await peak(rig, channel: 0)
        XCTAssertGreaterThan(heard, 0.05, "the cue on the patch plays")
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running)
    }

    /// The patch's own device picked again resends the routing when it does not match the patch's
    /// count (it cannot play); one that matches sends nothing.
    func testPickingTheSameDeviceAgainMendsARoutingOfAnotherLength() async throws {
        let (_, sc) = try await open()
        let row = try XCTUnwrap(sc.model.patches.first)
        let stale = PatchRow(
            id: row.id, name: row.name, outputCount: row.outputCount,
            mapping: PatchMapping(device: device, channels: [0]), resolution: nil)
        await sc.model.setMapping(stale, device: device)
        XCTAssertNil(sc.model.message)
        XCTAssertEqual(sc.model.patches.first?.mapping, PatchMapping(device: device, channels: [0, 1]))
    }

    /// Typed counts outside 1 to 128 are refused before anything is sent; the count stays.
    func testACueOutputCountOutsideOneTo128IsRefused() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        let sent = commands(rig).count
        for bad in ["0", "129", "abc", "-3"] {
            try type(bad, into: editor.countField)
            await editor.editing?.value
            await assertEventually("\(bad): \(editor.countField.stringValue)") { editor.countField.stringValue == "2" }
            XCTAssertEqual(editor.messageLabel.stringValue, loc("patchEditor.countRange"), bad)
        }
        XCTAssertEqual(commands(rig).count, sent, "nothing out of range is sent")
    }

    /// 128 cue outputs (QLab's most): every row is in the editor, each with its meter, and the
    /// matrix scrolls.
    func testA128OutputPatchShowsEveryRowWithItsMeter() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        await sc.model.setOutputCount(patch, 128)
        await editor.editing?.value
        editor.render()
        XCTAssertEqual(editor.outputFields.count, 128)
        XCTAssertEqual(editor.matrix.rowLabels.count, 128)
        XCTAssertEqual(editor.meter.fixedRows, 128, "a meter bar beside every row")
        XCTAssertEqual(editor.meter.frame.maxY, editor.matrix.meterRect(rows: 128).maxY - PatchRoutingView.headerH)
        XCTAssertGreaterThan(editor.matrix.frame.height, PatchRoutingView.rowH * 128)
        // Each level box is inside the matrix, on its own row.
        let last = try XCTUnwrap(editor.outputFields.last)
        XCTAssertTrue(editor.matrixRows.bounds.contains(last.frame))

        // Scrolled to the last row, the header still says what each column is, and the last row's
        // label pane is in view beside its boxes.
        let window = try XCTUnwrap(editor.window)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        window.contentView?.layoutSubtreeIfNeeded()
        let scroll = try XCTUnwrap(editor.matrix.enclosingScrollView)
        editor.matrix.scroll(NSPoint(x: 0, y: editor.matrix.frame.height))
        scroll.reflectScrolledClipView(scroll.contentView)
        window.contentView?.layoutSubtreeIfNeeded()
        let visible = scroll.convert(scroll.contentView.frame, to: nil)
        let header = editor.matrixHeader.convert(editor.matrixHeader.bounds, to: nil)
        // The header covers the top edge of what shows, and its labels are inside it.
        XCTAssertGreaterThanOrEqual(header.maxY, visible.maxY - 0.5, "header \(header) covers the top of \(visible)")
        XCTAssertGreaterThanOrEqual(header.minY, visible.minY, "header \(header) inside \(visible)")
        XCTAssertLessThanOrEqual(header.minY, visible.maxY - PatchRoutingView.headerH + 0.5, "the labels show")
        XCTAssertTrue(visible.intersects(last.convert(last.bounds, to: nil)), "the last row is in view")
        // The device's two outputs take cue outputs 1 and 2; the rest have none of their own (Q515).
        let mapped = try await mapping(rig)
        XCTAssertEqual(mapped?.channels, [0, 1])
    }

    /// A cue routed to cue output 100 of a 128-output patch plays: the editor's meter row 100
    /// lights, drawn beside its row, and a row the cue does not reach stays dark.
    func testA128OutputPatchsEditorMetersRow100WhileACueRoutedThereplays() async throws {
        let intro = intro
        let (rig, _, editor) = try await playing { url in
            try writeWAV(url.appendingPathComponent("media/a.wav"), seconds: 10)
            try editShow(url.appendingPathComponent("Demo.openlab")) { ws in
                guard var patches = ws["patches"]?.arrayValue, let first = patches[0]["outputs"]?.arrayValue?.first,
                    var lists = ws["cue_lists"]?.arrayValue, var cues = lists[0]["cues"]?.arrayValue,
                    let i = cues.firstIndex(where: { $0["id"]?.stringValue == intro.raw }),
                    var kind = cues[i]["kind"], var levels = kind["levels"]
                else { return XCTFail("the demo show has its patch and intro") }
                patches[0].set("outputs", .array(Array(repeating: first, count: 128)))
                ws.set("patches", .array(patches))
                let unity = JSONValue.object(["db": .double(0), "mute": .bool(false)])
                levels.set("outputs", .array(Array(repeating: unity, count: 128)))
                levels.set(
                    "crosspoints",
                    .array([
                        .object(["input": .int(0), "output": .int(99), "db": .double(0), "mute": .bool(false)])
                    ]))
                kind.set("levels", levels)
                cues[i].set("kind", kind)
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
            }
        }
        editor.render()
        XCTAssertEqual(editor.meter.fixedRows, 128)
        XCTAssertTrue(editor.meter.isOnScreen, "the editor's meter is live")
        let row100 = try await rowPeak(rig, row: 99)
        XCTAssertGreaterThan(row100, 0.01, "row 100 moves")
        let row1 = try await rowPeak(rig, row: 0)
        XCTAssertEqual(row1, 0, accuracy: 0.0001, "row 1 carries nothing")
        // Row 100's bar is drawn lit, level with its row's boxes.
        let bar = editor.meter.rowRect(99)
        let box = editor.matrix.cellRect(row: 99, column: 0)
        let barInMatrix = editor.matrix.convert(bar, from: editor.meter)
        XCTAssertTrue(
            barInMatrix.midY > box.minY && barInMatrix.midY < box.maxY, "the bar \(barInMatrix) is on row 100 \(box)")
        try await rig.advance(0.1)
        rig.store.meters.tick(0)
        let rep = try renderView(editor.meter)
        func lit(_ r: NSRect) -> Int {
            let scale = CGFloat(rep.pixelsWide) / editor.meter.bounds.width
            var n = 0
            for py in Int(r.minY * scale)..<max(Int(r.minY * scale) + 1, Int(r.maxY * scale)) {
                for px in 0..<rep.pixelsWide {
                    guard let c = rep.colorAt(x: px, y: py)?.usingColorSpace(.sRGB) else { continue }
                    let hi = max(c.redComponent, c.greenComponent, c.blueComponent)
                    if hi - min(c.redComponent, c.greenComponent, c.blueComponent) > 0.4 { n += 1 }
                }
            }
            return n
        }
        XCTAssertGreaterThan(lit(bar), 0, "row 100's bar is lit")
        XCTAssertEqual(lit(editor.meter.rowRect(0)), 0, "row 1's bar is dark")
    }

    /// The routing page's meter really draws: while a cue sounds through both cue outputs a bar is
    /// drawn for each row inside the meter column (between the level boxes and the crosspoints), and
    /// once the cue is stopped the column is blank again. (An always-blank meter would pass the
    /// test that nothing is drawn while no cue plays.)
    func testTheRoutingMeterDrawsABarPerSoundingRowInItsColumnAndNothingAfterTheCueStops() async throws {
        let (rig, _, editor) = try await playing(sounding())
        func drawn(_ what: String) throws -> [[Int]] {
            editor.meter.updateLive()
            let rep = try renderView(editor.meter)
            let scale = CGFloat(rep.pixelsWide) / editor.meter.bounds.width
            // Per row: the columns (view points) with any drawn pixel.
            return (0..<2).map { row in
                let top = Int((CGFloat(row) * PatchRoutingView.rowH) * scale)
                let bottom = Int((CGFloat(row + 1) * PatchRoutingView.rowH - 4) * scale)
                var xs: Set<Int> = []
                for py in top..<min(bottom, rep.pixelsHigh) {
                    for px in 0..<rep.pixelsWide where (rep.colorAt(x: px, y: py)?.alphaComponent ?? 0) > 0.2 {
                        xs.insert(px)
                    }
                }
                return xs.sorted()
            }
        }
        // Run the meters for a while, reading each report, then look at what is drawn.
        _ = try await rowPeak(rig, row: 0)
        let playing = try drawn("while it plays")
        XCTAssertFalse(playing[0].isEmpty, "a bar is drawn for cue output 1")
        XCTAssertFalse(playing[1].isEmpty, "a bar is drawn for cue output 2")
        // The bar sits in the column, between the level boxes and the crosspoints.
        let column = editor.matrix.meterRect(rows: 2)
        XCTAssertGreaterThanOrEqual(editor.meter.frame.minX, column.minX - 1)
        XCTAssertLessThanOrEqual(editor.meter.frame.maxX, column.maxX + 1)
        XCTAssertLessThanOrEqual(column.maxX, editor.matrix.cellRect(row: 0, column: 0).minX)

        _ = await rig.store.transport(.hardStop(cue: intro))
        try await rig.advance(2)
        rig.store.meters.reset()
        try await rig.advance(0.5)
        rig.store.meters.tick(0)
        let after = try drawn("after it stops")
        XCTAssertTrue(after.allSatisfy(\.isEmpty), "no bar once the cue has stopped: \(after)")
        editor.close()
    }

    /// A silent patch draws no meter at all: no empty track beside the level boxes.
    func testTheRoutingMeterDrawsNothingWhileNoCuePlays() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        editor.render()
        XCTAssertFalse(editor.meter.drawsIdleTrack)
        let rep = try renderView(editor.meter)
        for py in 0..<rep.pixelsHigh {
            for px in 0..<rep.pixelsWide {
                XCTAssertEqual(rep.colorAt(x: px, y: py)?.alphaComponent ?? 0, 0, accuracy: 0.001)
            }
        }
    }

    /// Checklist: an Audio cue is selected → the I/O tab's edit button, and a button on the Levels
    /// tab, open the editor for that cue's patch.
    func testTheIOAndLevelsTabButtonsOpenTheEditorForTheCuesPatch() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        wc.inspector.setSelection([intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "io")
        await settle()
        XCTAssertTrue(wc.inspector.editPatchButton.isEnabled)
        wc.inspector.editPatchButton.performClick(nil)
        let editor = try XCTUnwrap(wc.existingSettingsWindow?.patchEditor)
        XCTAssertEqual(editor.patchID, patch)
        XCTAssertTrue(editor.window?.isVisible == true)
        XCTAssertFalse(wc.settingsWindow.window?.isVisible == true, "only the editor opens")
        editor.close()

        wc.inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        await settle()
        let levelsButton = wc.inspector.audioLevels.editPatchButton
        XCTAssertTrue(levelsButton.isEnabled)
        levelsButton.performClick(nil)
        XCTAssertTrue(wc.settingsWindow.patchEditor === editor, "the same patch's editor")
        XCTAssertTrue(editor.window?.isVisible == true)
        editor.close()

        // In Show Mode the buttons are off, as every edit is.
        await wc.requestShowMode(true)
        await settle()
        XCTAssertFalse(wc.inspector.editPatchButton.isEnabled)
        XCTAssertFalse(levelsButton.isEnabled)
        XCTAssertNil(wc.editPatch(patch))
    }

    /// A warning already there when the window opens is drawn before the table has its width: once
    /// laid out, its row is as tall as its text, with no blank band under it.
    func testAWarningThereWhenTheWindowOpensLeavesNoBlankBandUnderIt() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        try await loseDevice(rig)
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        await sc.present().value
        sc.tabs.selectTabViewItem(withIdentifier: "audio")
        let warning = String(format: loc("settings.audio.problem.deviceMissing"), device)
        await assertEventually { sc.patchProblemLabels.first?.stringValue == warning }
        XCTAssertEqual(sc.model.patches.count, 1, "the warning's row is the table's last")
        let line = sc.patchProblemLabels[0]
        await assertEventually("the row ends where its text does") {
            sc.window?.contentView?.layoutSubtreeIfNeeded()
            let needs =
                line.cell?.cellSize(
                    forBounds: NSRect(x: 0, y: 0, width: line.frame.width, height: 10_000)
                ).height ?? 0
            let below =
                line.convert(line.bounds, to: nil).minY
                - sc.patchGrid.convert(sc.patchGrid.bounds, to: nil).minY
            return abs(line.frame.height - needs) < 2 && abs(below) < 2
        }
        sc.close()
    }

    /// Checklist: a patch whose device is missing → its row and the editor show the warning; the
    /// status window lists it.
    func testAPatchWhoseDeviceIsMissingIsWarnedInItsRowTheEditorAndTheStatusWindow() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        try await loseDevice(rig)
        let warning = String(format: loc("settings.audio.problem.deviceMissing"), device)
        await assertEventually { sc.patchProblemLabels.first?.stringValue == warning }
        XCTAssertFalse(try XCTUnwrap(sc.patchGrid.cell(for: sc.patchProblemLabels[0])?.row).isHidden)
        // The line is as tall as its text at the table's width: no blank band under it.
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let line = sc.patchProblemLabels[0]
        let needs = try XCTUnwrap(line.cell).cellSize(
            forBounds: NSRect(x: 0, y: 0, width: line.frame.width, height: 10_000)
        ).height
        XCTAssertEqual(line.frame.height, needs, accuracy: 2, "no blank band under the warning")
        XCTAssertEqual(sc.model.patches.count, 1, "the warning's row is the table's last")
        let lineInWindow = line.convert(line.bounds, to: nil)
        let gridInWindow = sc.patchGrid.convert(sc.patchGrid.bounds, to: nil)
        XCTAssertEqual(lineInWindow.minY, gridInWindow.minY, accuracy: 2, "the row ends where its text does")
        await assertEventually("the device is shown as not connected once the list has lost it") {
            sc.patchDevicePopups.first?.titleOfSelectedItem
                == String(format: loc("settings.audio.notConnected"), self.device)
        }
        await assertEventually { editor.problemLabel.stringValue == warning }
        XCTAssertFalse(editor.problemLabel.isHidden)
        // The status window's warnings list has one entry for the device.
        let deviceTitle = String(format: loc("warnings.device"), device)
        let rows = WarningRows.make(store: rig.store)
        XCTAssertEqual(rows.filter { $0.title == deviceTitle }.count, 1, "\(rows.map(\.title))")

        // Back again: the warning goes from all three.
        guard case .success = await engine.request(.restoreDevice()) else { return XCTFail("restore_device") }
        try await rig.advance(2)
        await assertEventually { sc.patchProblemLabels.first?.stringValue == "" }
        await assertEventually { editor.problemLabel.stringValue == "" }
        await assertEventually {
            !WarningRows.make(store: rig.store).contains { $0.title == deviceTitle }
        }
    }

    /// A connected device the engine cannot use (wrong rate, a failed first open): the row and the
    /// editor say why in the engine's words, never "not connected"; one whose first open is still
    /// under way says so.
    func testAConnectedDeviceThatCannotBeUsedIsWarnedWithItsReason() async throws {
        let (_, sc) = try await open()
        let row = try XCTUnwrap(sc.model.patches.first)
        func resolution(_ json: String) throws -> WireVariant {
            try JSONDecoder().decode(WireVariant.self, from: Data(json.utf8))
        }
        let unusable = PatchRow(
            id: row.id, name: row.name, outputCount: 2, mapping: row.mapping,
            resolution: try resolution(
                #"{"type":"device_missing","device":"openLab Virtual Output","reason":"it cannot play at 48000 Hz"}"#))
        XCTAssertEqual(
            sc.model.problem(of: unusable), .deviceUnusable(device: device, reason: "it cannot play at 48000 Hz"))
        XCTAssertEqual(
            sc.model.problemText(try XCTUnwrap(sc.model.problem(of: unusable))),
            String(format: loc("settings.audio.problem.deviceUnusable"), device, "it cannot play at 48000 Hz"))
        let opening = PatchRow(
            id: row.id, name: row.name, outputCount: 2, mapping: row.mapping,
            resolution: try resolution(#"{"type":"device_missing","device":"openLab Virtual Output"}"#))
        XCTAssertEqual(sc.model.problem(of: opening), .deviceOpening(device), "listed, no reason: opening")
    }

    /// Remove on a patch a cue plays through: our own sentence names the patch and the cue by number
    /// and name; nothing is sent, and the table does not move or shrink for the message.
    func testRemovingAPatchACueUsesSaysWhichCueAndKeepsTheTableInPlace() async throws {
        let (rig, sc) = try await open()
        sc.window?.setContentSize(try XCTUnwrap(sc.window?.contentMinSize))
        sc.patchAddButton.performClick(nil)
        await assertEventually { sc.patchRemoveButtons.count == 2 }
        let second = try XCTUnwrap(sc.model.patches.last?.id)
        guard
            case .success = await rig.store.send(
                command: .setProperty(intro, .kindFields(["patch": .string(second.raw)])))
        else { return XCTFail("repatch") }
        await settle()
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let table = try XCTUnwrap(sc.patchGridHolder.enclosingScrollView)
        let before = table.convert(table.bounds, to: nil)
        let sent = commands(rig).count
        sc.patchRemoveButtons[1].performClick(nil)
        let expected = String(
            format: loc("settings.audio.patchInUse"), String(format: loc("settings.audio.newPatchName"), 2), "1 Intro")
        await assertEventually { sc.messageLabel.stringValue == expected }
        XCTAssertEqual(commands(rig).count, sent, "nothing sent")
        XCTAssertEqual(rig.store.model?.patches.count, 2)
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(table.convert(table.bounds, to: nil), before, "the table keeps its place and size")

        // Long patch and cue names: cut in the middle, and the whole sentence is drawn.
        let long = String(repeating: "Front of house main pair ", count: 4)
        await sc.model.renamePatch(second, to: long)
        guard case .success = await rig.store.send(command: .setProperty(intro, .name(long))) else {
            return XCTFail("rename cue")
        }
        await settle()
        sc.patchRemoveButtons[1].performClick(nil)
        await assertEventually { sc.messageLabel.stringValue.contains(WorkspaceSettingsModel.middleCut(long)) }
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let cell = try XCTUnwrap(sc.messageLabel.cell)
        let needs = cell.cellSize(
            forBounds: NSRect(x: 0, y: 0, width: sc.messageLabel.frame.width, height: 10_000)
        ).height
        XCTAssertLessThanOrEqual(needs, sc.messageLabel.frame.height + 1, "the sentence is not cut")
        XCTAssertTrue(sc.messageLabel.stringValue.hasSuffix(String(loc("settings.audio.patchInUse").suffix(20))))
        XCTAssertEqual(table.convert(table.bounds, to: nil), before, "the table still keeps its place")
    }

    /// A patch set to no device in the table is warned about in its row and the status window.
    func testAPatchSetToNoDeviceIsWarnedInItsRowAndTheStatusWindow() async throws {
        let (rig, sc) = try await open()
        try pick(loc("settings.audio.noDevice"), in: sc.patchDevicePopups[0])
        await assertEventually { sc.patchProblemLabels.first?.stringValue == loc("settings.audio.problem.unmapped") }
        try await rig.advance(0.1)
        try await rig.advance(0.5)
        let rows = WarningRows.make(store: rig.store)
        XCTAssertTrue(rows.contains { $0.detail.contains("Patch Main has no audio device") }, "\(rows)")
    }

    /// Checklist: a cue is playing on the patch while the editor's routing is changed → the change is
    /// heard at once. Cue output 2 is silenced first, so device
    /// output 2 is quiet until cue output 1 is sent there too.
    func testRoutingChangedUnderAPlayingCueIsHeardAtOnceAndTheEditorMetersMove() async throws {
        let (rig, _, editor) = try await playing(sounding())
        XCTAssertTrue(editor.meter.isOnScreen, "the editor's meter is live")
        XCTAssertEqual(editor.meter.source, .output(patch))
        try type("-inf", into: editor.outputFields[1])
        await assertEventually { self.patchLevels(rig).outputs == [0, -120] }
        let quiet = try await peak(rig, channel: 1)
        XCTAssertEqual(quiet, 0, accuracy: 0.0001, "device output 2 is silent")

        // Row 1's box under device output 2, typed in.
        try typeCrosspoint("0", row: 0, column: 1, in: editor)
        await assertEventually { self.crosspoints(rig) == [[0, 1, 0]] }
        await assertEventually { self.drawnLevels(editor) == [[0, 0], [nil, 0]] }
        let heard = try await peak(rig, channel: 1)
        XCTAssertGreaterThan(heard, 0.05, "device output 2 now carries cue output 1")
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running, "the cue plays on")
        // The editor's meter rows are the cue outputs themselves: row 1 moves, row 2 (silenced in
        // the patch) stays dark though device output 2 now carries cue output 1.
        XCTAssertTrue(editor.meter.bank === rig.store.meters)
        XCTAssertGreaterThan(rig.store.meters.visibleCount, 0, "the editor's meter is registered")
        let row1 = try await rowPeak(rig, row: 0)
        let row2 = try await rowPeak(rig, row: 1)
        XCTAssertGreaterThan(row1, 0.05, "row 1 moves")
        XCTAssertEqual(row2, 0, accuracy: 0.0001, "row 2 stays dark")
    }

    // MARK: Routing matrix, device outputs and the editor's foot (AUD-07)

    /// Checklist: Patch editor, Routing → a cue output is sent to two device outputs at different
    /// levels → a cue on that patch is heard on both at those levels. Cue output 2 is silenced, so
    /// each device output carries cue output 1 only.
    func testPatchEditorRoutingACueOutputSentToTwoDeviceOutputsAtDifferentLevelsIsHeardOnBothAtThoseLevels()
        async throws
    {
        let (rig, _, editor) = try await playing(sounding())
        try type("-inf", into: editor.outputFields[1])
        await assertEventually { self.patchLevels(rig).outputs == [0, -120] }
        let full = try await peak(rig, channel: 0)
        XCTAssertGreaterThan(full, 0.05, "cue output 1 is heard on device output 1")

        try typeCrosspoint("-6", row: 0, column: 0, in: editor)
        await assertEventually { self.crosspoints(rig) == [[0, 0, -6]] }
        try typeCrosspoint("-12", row: 0, column: 1, in: editor)
        await assertEventually { self.crosspoints(rig) == [[0, 0, -6], [0, 1, -12]] }
        // Drawn as typed: each box its own level.
        await assertEventually { self.drawnLevels(editor) == [[-6, -12], [nil, 0]] }
        XCTAssertTrue(editor.crosspointField.isHidden, "the typing box closed")
        let one = try await peak(rig, channel: 0)
        let two = try await peak(rig, channel: 1)
        XCTAssertEqual(Double(one / full), pow(10, -6.0 / 20), accuracy: 0.05, "device output 1 at -6 dB")
        XCTAssertEqual(Double(two / full), pow(10, -12.0 / 20), accuracy: 0.05, "device output 2 at -12 dB")
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running)
        XCTAssertEqual(
            editor.matrix.accessibilityValue() as? String, "1→1 -6.0, 1→2 -12.0, 2→2 0.0", "what is drawn")
    }

    /// Checklist: a crosspoint's level is typed while a cue plays → the change is heard at once, with
    /// no click (the ramp is proven sample by sample on the engine). Typing it empty stops it; a
    /// stray Space changes nothing; Esc drops what was typed.
    func testACrosspointsLevelTypedWhileACuePlaysIsHeardAtOnceWithNoClick() async throws {
        let (rig, _, editor) = try await playing(sounding())
        let full = try await peak(rig, channel: 1)
        try typeCrosspoint("-20", row: 1, column: 1, in: editor)
        await assertEventually { self.crosspoints(rig) == [[1, 1, -20]] }
        let lowered = try await peak(rig, channel: 1)
        XCTAssertEqual(Double(lowered / full), pow(10, -20.0 / 20), accuracy: 0.02, "heard at once at -20 dB")
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running, "the cue plays on, not restarted")

        // A stray Space (the GO key) in the box: nothing is sent.
        let sent = commands(rig).count
        try typeCrosspoint(" ", row: 1, column: 1, in: editor)
        await settle()
        XCTAssertEqual(commands(rig).count, sent, "white space is no change")
        // Esc while typing: the box closes, nothing is sent.
        try typeCrosspointThenEscape("-3", row: 1, column: 1, in: editor)
        XCTAssertEqual(commands(rig).count, sent, "Esc sends nothing")
        // Emptied: cue output 2 no longer reaches device output 2.
        try typeCrosspoint("", row: 1, column: 1, in: editor)
        await assertEventually { self.crosspoints(rig) == [[1, 1, -120]] }
        await assertEventually { self.drawnLevels(editor) == [[0, nil], [nil, nil]] }
        let off = try await peak(rig, channel: 1)
        XCTAssertEqual(off, 0, accuracy: 0.0001)
        // Typed 0 where the mapping sends it: back to the mapping, the list empty again.
        try typeCrosspoint("0", row: 1, column: 1, in: editor)
        await assertEventually { self.crosspoints(rig).isEmpty }
    }

    /// ui-qa: the patch editor's row meter shows its cue output wherever the crosspoints send it.
    /// Cue output 1 taken off its mapped device output (1→1 at -inf) and sent to device output 2
    /// lights row 1 though device output 1 is silent; cue output 2, silenced in the patch, keeps
    /// row 2 dark though device output 2 is sounding.
    func testARowMeterFollowsItsCueOutputNotTheDeviceOutputItIsMappedTo() async throws {
        let (rig, _, editor) = try await playing(sounding())
        try type("-inf", into: editor.outputFields[1])
        try typeCrosspoint("", row: 0, column: 0, in: editor)
        try typeCrosspoint("0", row: 0, column: 1, in: editor)
        await assertEventually { self.crosspoints(rig) == [[0, 0, -120], [0, 1, 0]] }
        await assertEventually { self.patchLevels(rig).outputs == [0, -120] }
        let deviceOne = try await peak(rig, channel: 0)
        let deviceTwo = try await peak(rig, channel: 1)
        XCTAssertEqual(deviceOne, 0, accuracy: 0.0001, "device output 1 hears nothing")
        XCTAssertGreaterThan(deviceTwo, 0.05, "device output 2 carries cue output 1")
        let row1 = try await rowPeak(rig, row: 0)
        let row2 = try await rowPeak(rig, row: 1)
        XCTAssertGreaterThan(row1, 0.05, "row 1 lights")
        XCTAssertEqual(row2, 0, accuracy: 0.0001, "row 2 stays dark")
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running)
    }

    /// A show whose patch routes cue output 1 to device output `to` (from 1) and, with `muted`, has
    /// cue output 2 muted.
    private func routedFar(to: Int, muted: Bool = false) -> (URL) throws -> Void {
        { url in
            try editShow(url.appendingPathComponent("Demo.openlab")) { ws in
                guard var patches = ws["patches"]?.arrayValue, !patches.isEmpty else { return }
                patches[0].set(
                    "crosspoints",
                    .array([.object(["output": .int(0), "device_output": .int(Int64(to - 1)), "db": .double(0)])]))
                if muted, var outputs = patches[0]["outputs"]?.arrayValue, outputs.count > 1 {
                    outputs[1].set("mute", .bool(true))
                    patches[0].set("outputs", .array(outputs))
                }
                ws.set("patches", .array(patches))
            }
        }
    }

    /// ui-qa D2: the routing grid scrolled sideways: the column titles stay in their corner over
    /// the left columns, and the device outputs' strips pass under it, never over the names or levels.
    func testScrollingTheRoutingGridSidewaysKeepsTheColumnTitlesInTheirCorner() async throws {
        let (_, sc) = try await open(edit: routedFar(to: 40))
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        await assertEventually { editor.matrix.deviceOutputs == 40 }
        let scroll = try XCTUnwrap(editor.matrix.enclosingScrollView)
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        editor.matrix.scroll(NSPoint(x: 900, y: 0))
        scroll.tile()
        XCTAssertGreaterThan(scroll.contentView.bounds.minX, 0, "scrolled sideways")
        let clip = scroll.contentView.frame
        let corner = editor.matrixCorner.frame
        XCTAssertEqual(corner.minX, clip.minX)
        if scroll.isFlipped {
            XCTAssertEqual(corner.minY, clip.minY, "on the clip's top edge")
        } else {
            XCTAssertEqual(corner.maxY, clip.maxY, "on the clip's top edge")
        }
        XCTAssertEqual(corner.width, PatchRoutingView.crossX, "as wide as the left columns")
        XCTAssertEqual(corner.height, PatchRoutingView.headerH)
        // Over everything else in the scroll view: the floating panes' container too.
        XCTAssertTrue(scroll.subviews.last === editor.matrixCorner, "\(scroll.subviews)")
        XCTAssertTrue(editor.matrixCorner.isOpaque, "what passes under it is hidden")
        // A strip scrolled out left of the visible columns is hidden, not left as a sliver at the
        // scroll view's border; the strips still in view stay.
        let edge = scroll.contentView.bounds.minX + PatchRoutingView.crossX
        for d in 0..<editor.deviceFaders.count {
            let gone = PatchRoutingView.stripMidX(column: d) + PatchRoutingView.cellW / 2 <= edge
            for v in [editor.deviceFaders[d], editor.deviceMutes[d], editor.deviceFields[d]] as [NSView] {
                XCTAssertEqual(v.isHidden, gone, "strip \(d + 1)")
            }
        }
        XCTAssertTrue(editor.deviceFaders[0].isHidden)
        XCTAssertFalse(editor.deviceFaders[39].isHidden)
    }

    /// ui-qa D3, D6: an editor left open while its device is lost says the device is not connected
    /// (not that it has no outputs), and once the device is back shows it as it is again, with no
    /// stale note, by itself.
    func testAnOpenEditorFollowsItsNamedDeviceLostAndBack() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        try await status(rig)
        try await loseDevice(rig)
        await assertEventually("the editor shows the device gone") {
            editor.devicePopup.titleOfSelectedItem == String(format: loc("settings.audio.notConnected"), self.device)
        }
        await assertEventually { editor.routingNote.stringValue.contains(loc("patchEditor.notConnectedNote")) }
        XCTAssertFalse(editor.routingNote.stringValue.contains("0 outputs"))
        guard case .success = await engine.request(.restoreDevice()) else { return XCTFail("restore_device") }
        try await rig.advance(6)
        await assertEventually("the editor shows the device back") {
            editor.devicePopup.titleOfSelectedItem == self.device && editor.matrix.usable == 2
                && !editor.routingNote.stringValue.contains(loc("patchEditor.notConnectedNote"))
                && editor.deviceTitles.allSatisfy { $0.textColor == .labelColor }
        }
    }

    /// A cue output muted in the show reads red on its row (its level kept, a tooltip saying why)
    /// and the row has no mute button, as QLab 5's has none; Unmute All still clears it.
    func testAMutedCueOutputReadsRedWithNoMuteButtonOnItsRow() async throws {
        let (rig, sc) = try await open(edit: routedFar(to: 2, muted: true))
        let editor = try await edit(in: sc)
        await assertEventually { editor.outputFields.count == 2 }
        await assertEventually { editor.outputFields[1].textColor == .systemRed }
        XCTAssertEqual(editor.outputFields[1].stringValue, "0.0", "muting keeps the level")
        XCTAssertEqual(editor.outputFields[1].toolTip, loc("patchEditor.outputMuted"))
        XCTAssertNil(editor.outputFields[0].toolTip)
        XCTAssertEqual(
            editor.matrix.rowLabels, ["1", String(format: loc("patchEditor.mutedRow"), "2")],
            "not by colour alone: the muted row says so")
        XCTAssertEqual(editor.outputFields[1].accessibilityLabel(), loc("patchEditor.outputMuted"))
        XCTAssertTrue(
            editor.matrixRows.subviews.allSatisfy { !($0 is NSButton) }, "no button on a cue output's row")
        let mutes = {
            (rig.store.model?.patches.first?.raw["outputs"]?.arrayValue ?? []).map { o -> Bool in
                if case .bool(true) = o["mute"] { return true }
                return false
            }
        }
        XCTAssertEqual(mutes(), [false, true])
        editor.unmuteButton.performClick(nil)
        await assertEventually { mutes() == [false, false] }
        await assertEventually { editor.outputFields[1].textColor == .controlTextColor }
        XCTAssertNil(editor.outputFields[1].toolTip)
        XCTAssertEqual(editor.matrix.rowLabels, ["1", "2"])
    }

    /// Opens a crosspoint's box, types and presses Esc.
    private func typeCrosspointThenEscape(_ text: String, row: Int, column: Int, in editor: PatchEditorWindowController)
        throws
    {
        let window = try XCTUnwrap(editor.window)
        let box = editor.matrix.boxRect(row: row, column: column)
        try click(at: NSPoint(x: box.midX, y: box.midY), in: editor.matrix, window: window, count: 2)
        let fieldEditor = try XCTUnwrap(editor.crosspointField.currentEditor())
        fieldEditor.string = text
        editor.crosspointField.delegate?.controlTextDidChange?(
            Notification(name: NSControl.textDidChangeNotification, object: editor.crosspointField))
        fieldEditor.doCommand(by: #selector(NSResponder.cancelOperation(_:)))
        XCTAssertTrue(editor.crosspointField.isHidden, "Esc closes the box")
    }

    /// Checklist: Device Outputs → each device output has its own level and mute; lowering one
    /// lowers everything sent to it. Cue output 1 is also sent to device output 2, so device
    /// output 2 carries both cue outputs; lowering it lowers both and leaves device output 1 alone.
    func testDeviceOutputsEachDeviceOutputHasItsOwnLevelAndMuteAndLoweringOneLowersEverythingSentToIt()
        async throws
    {
        let (rig, _, editor) = try await playing(sounding())
        try typeCrosspoint("0", row: 0, column: 1, in: editor)
        await assertEventually { self.crosspoints(rig) == [[0, 1, 0]] }
        let one = try await peak(rig, channel: 0)
        let both = try await peak(rig, channel: 1)
        try type("-12", into: editor.deviceFields[1])
        await assertEventually { self.deviceOutputs(rig) == [[1, -12, 0]] }
        await assertEventually { editor.deviceFields[1].stringValue == "-12.0" }
        // Heard through the meters, which run while the routing tab (with the editor's meter) shows.
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        let lowered = try await peak(rig, channel: 1)
        XCTAssertEqual(Double(lowered / both), pow(10, -12.0 / 20), accuracy: 0.02, "all of it, 12 dB down")
        let untouched = try await peak(rig, channel: 0)
        XCTAssertEqual(untouched, one, accuracy: one * 0.02, "device output 1 is not changed")

        // Mute: silent; the level is kept and the matrix says so over its column.
        editor.deviceMutes[1].performClick(nil)
        await assertEventually { self.deviceOutputs(rig) == [[1, -12, 1]] }
        await assertEventually { editor.deviceMutes[1].state == .on }
        await assertEventually { editor.matrix.routing.deviceOutput(1).mute }
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        let muted = try await peak(rig, channel: 1)
        XCTAssertEqual(muted, 0, accuracy: 0.0001)
        XCTAssertEqual(editor.deviceFields[1].stringValue, "-12.0", "muting keeps the level")
        XCTAssertTrue(editor.unmuteButton.isEnabled)
        guard
            case .success = await rig.store.send(
                command: .setPatchDeviceOutputMute(patch, deviceOutput: 1, mute: false))
        else { return XCTFail("unmute") }
        await assertEventually { self.deviceOutputs(rig) == [[1, -12, 0]] }
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running)
    }

    /// Checklist: the editor's buttons to set routing from another patch or to defaults, and to
    /// clear mutes. A second patch is given the first's routing (main, cue output levels and mutes,
    /// crosspoints, device outputs) in one undo step; Unmute All clears every mute; Defaults puts
    /// the first patch back as a new one routes.
    func testTheEditorsButtonsSetRoutingFromAnotherPatchOrToDefaultsAndClearMutes() async throws {
        let (rig, sc) = try await open()
        let main = try await edit(in: sc)
        try type("-3", into: main.mainField)
        try typeCrosspoint("-6", row: 0, column: 1, in: main)
        guard
            case .success = await rig.store.send(command: .setPatchDeviceOutputMute(patch, deviceOutput: 0, mute: true))
        else { return XCTFail("mute") }
        await assertEventually {
            self.crosspoints(rig) == [[0, 1, -6]] && self.deviceOutputs(rig) == [[0, 0, 1]]
                && self.patchLevels(rig).main == -3
        }
        let added0 = await sc.model.addPatch()
        let added = try XCTUnwrap(added0)
        await assertEventually { sc.patchEditButtons.count == 2 }
        main.close()
        let other = try await edit(row: 2, in: sc)
        let titles = other.copyPopup.itemTitles
        XCTAssertEqual(
            titles.filter { !$0.isEmpty },
            [
                loc("patchEditor.copyRouting"), loc("patchEditor.copyDefaults"),
                String(format: loc("patchEditor.copyFrom"), "Main"),
            ])
        XCTAssertFalse(other.unmuteButton.isEnabled, "nothing muted")
        try pick(String(format: loc("patchEditor.copyFrom"), "Main"), in: other.copyPopup)
        await assertEventually {
            self.crosspoints(rig, of: added) == [[0, 1, -6]] && self.deviceOutputs(rig, of: added) == [[0, 0, 1]]
        }
        let copied = rig.store.model?.patches.first { $0.id == added }
        XCTAssertEqual(copied?.raw["master_db"]?.doubleValue, -3)
        await assertEventually { self.drawnLevels(other) == [[0, -6], [nil, 0]] }
        await assertEventually { other.unmuteButton.isEnabled }

        // Unmute All: one step, every mute off, levels kept.
        other.unmuteButton.performClick(nil)
        await assertEventually { self.deviceOutputs(rig, of: added).isEmpty }
        await assertEventually { !other.unmuteButton.isEnabled }
        // Undone: the mute is back; undone again: the copy is gone in one step.
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually { self.deviceOutputs(rig, of: added) == [[0, 0, 1]] }
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually {
            self.crosspoints(rig, of: added).isEmpty && self.deviceOutputs(rig, of: added).isEmpty
                && rig.store.model?.patches.first { $0.id == added }?.raw["master_db"]?.doubleValue == 0
        }

        // Defaults on the first patch: no crosspoints, no device-output settings, main at 0 dB.
        other.close()
        let again = try await edit(in: sc)
        try pick(loc("patchEditor.copyDefaults"), in: again.copyPopup)
        await assertEventually {
            self.crosspoints(rig).isEmpty && self.deviceOutputs(rig).isEmpty && self.patchLevels(rig).main == 0
        }
        await assertEventually { self.drawnLevels(again) == [[0, nil], [nil, 0]] }
    }

    /// A cue output is named and the default routing copied before the engine has answered the name: the copy,
    /// which sends every output, keeps it.
    func testAnOutputNamedJustBeforeARoutingIsCopiedKeepsItsName() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        try type("-3", into: editor.outputFields[0])
        await assertEventually { self.patchLevels(rig).outputs.first == -3 }
        editor.tabs.selectTabViewItem(withIdentifier: "cueOutputs")
        rig.wire.holdResults = true
        try type("Stalls", into: editor.outputNameFields[0])
        try pick(loc("patchEditor.copyDefaults"), in: editor.copyPopup)
        await settle()
        rig.wire.holdResults = false
        rig.wire.releaseResults()
        await assertEventually("the defaults") { self.patchLevels(rig).outputs.first == 0 }
        let outputs = rig.store.model?.patches.first?.raw["outputs"]?.arrayValue
        XCTAssertEqual(outputs?.first?["name"]?.stringValue, "Stalls")
    }

    /// Checklist: a show saved with such routing reopens with it; on a machine with fewer device
    /// outputs the missing ones are warned about, not lost. The show routes cue output 1 to device
    /// output 4 and sets device output 5; the virtual device has 2.
    func testAShowSavedWithRoutingReopensWithItAndOnFewerDeviceOutputsTheMissingOnesAreWarnedNotLost()
        async throws
    {
        let routed: (URL) throws -> Void = { url in
            try editShow(url.appendingPathComponent("Demo.openlab")) { ws in
                guard var patches = ws["patches"]?.arrayValue, !patches.isEmpty else { return }
                patches[0].set(
                    "crosspoints",
                    .array([
                        .object(["output": .int(0), "device_output": .int(1), "db": .double(-6)]),
                        .object(["output": .int(0), "device_output": .int(3), "db": .double(-3)]),
                    ]))
                patches[0].set(
                    "device_outputs",
                    .array([.object(["device_output": .int(4), "level_db": .double(-10), "mute": .bool(true)])]))
                ws.set("patches", .array(patches))
            }
        }
        let (rig, sc) = try await open(edit: routed)
        let editor = try await edit(in: sc)
        // Kept and drawn: five columns, the three the device lacks in red, a note saying so.
        await assertEventually { editor.matrix.deviceOutputs == 5 && editor.matrix.usable == 2 }
        XCTAssertEqual(editor.matrix.routing.level(0, 3), -3)
        XCTAssertEqual(editor.matrix.routing.level(0, 1), -6)
        XCTAssertTrue(
            editor.routingNote.stringValue.contains(String(format: loc("patchEditor.beyond"), 2, 5)),
            editor.routingNote.stringValue)
        XCTAssertEqual(editor.deviceFields.count, 5)
        XCTAssertTrue(editor.matrix.routing.deviceOutput(4).mute)
        XCTAssertEqual(editor.deviceFields[4].stringValue, "-10.0")
        // Warned in the status window, naming the device and the patch (Q510).
        try await status(rig)
        await assertEventually {
            WarningRows.make(store: rig.store).contains {
                $0.title == String(format: loc("warnings.device"), self.device)
                    && $0.detail == String(format: loc("warnings.patchRoutingBeyond"), "Main")
            }
        }

        guard case .success = await rig.store.save() else { return XCTFail("save") }
        let path = try XCTUnwrap(rig.store.document?.path)
        let saved = try XCTUnwrap(JSONValue.parse(try String(contentsOf: URL(fileURLWithPath: path), encoding: .utf8)))
        let patch = try XCTUnwrap(saved["workspace"]?["patches"]?.arrayValue?.first)
        XCTAssertEqual(patch["crosspoints"]?.arrayValue?.count, 2, "not lost")
        XCTAssertEqual(patch["device_outputs"]?.arrayValue?.count, 1, "not lost")
        let doc = try XCTUnwrap(rig.doc)
        guard case .success = await rig.testEngine.app.send({ .close(id: $0, doc: doc, discardChanges: false) }) else {
            return XCTFail("close")
        }
        guard case .success(let ok) = await rig.testEngine.request(.open(path: path, recovery: nil)),
            case .opened(let reopenedDoc)? = ok.data
        else { return XCTFail("reopen") }
        let reopened = Rig(engine: rig.testEngine, workspace: reopenedDoc)
        guard await reopened.connect() else { return XCTFail("reconnect") }
        let again = WorkspaceSettingsWindowController(store: reopened.store)
        addTeardownBlock { @MainActor in again.close() }
        await again.present().value
        let editorAgain = try await edit(in: again)
        await assertEventually { editorAgain.matrix.routing.level(0, 3) == -3 && editorAgain.matrix.deviceOutputs == 5 }
    }

    /// Esc while a patch name is typed in place, by the real key path (the app's key monitor, then
    /// the window): the app panics, as Esc does from any window (Q104), and the event goes on to the
    /// field, which drops the typing; the name stays and no rename is sent.
    func testEscInAPatchNameFieldKeepsTheNameAndOnlyPanics() async throws {
        let (rig, sc) = try await open(edit: sounding())
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        let app = AppController(session: session, scheduler: ManualScheduler())
        app.keyWindow = { sc.window }
        session.start()
        defer { session.stop() }
        await assertEventually { session.connectionState == .connected }
        guard case .success = await rig.store.transport(.start(cue: intro)) else { return XCTFail("start") }
        try await rig.advance(0.5)
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running)

        let window = try XCTUnwrap(sc.window)
        let field = sc.patchNameFields[0]
        window.makeFirstResponder(field)
        let editor = try XCTUnwrap(field.currentEditor())
        editor.string = "Typed"
        (field.delegate as? NSTextFieldDelegate)?.controlTextDidChange?(
            Notification(name: NSControl.textDidChangeNotification, object: field))
        let sent = commands(rig).count
        let esc = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: false,
                keyCode: 53))
        let onward = app.handleKeyDown(esc)
        XCTAssertTrue(onward === esc, "Esc goes on to the field")
        window.sendEvent(esc)
        window.makeFirstResponder(nil)
        await settle()
        try await rig.advance(1)
        await assertEventually("the app panicked") { rig.store.cueStates[intro]?.state.isActive == false }
        XCTAssertEqual(rig.store.model?.patches.first?.raw["name"]?.stringValue, "Main")
        await assertEventually { sc.patchNameFields.first?.stringValue == "Main" }
        XCTAssertFalse(
            commands(rig).dropFirst(sent).contains { $0["property"]?["type"]?.stringValue == "name" },
            "no rename sent")
    }

    /// ui-qa D1: an open patch editor follows the device being lost and coming back by itself,
    /// also with the settings window closed: its pop-up, its problem line and its routing say
    /// what the device is now, never what it was one change earlier.
    func testAnOpenEditorFollowsItsDeviceLostAndBackWithTheSettingsWindowClosed() async throws {
        let (rig, sc) = try await open()
        let system = String(format: loc("settings.audio.systemOutput"), device)
        try pick(system, in: try XCTUnwrap(sc.patchDevicePopups.first))
        await assertEventually { sc.model.patches.first?.mapping?.system == true }
        let editor = try await edit(in: sc)
        XCTAssertEqual(editor.devicePopup.titleOfSelectedItem, system)
        // The settings window closed by its title bar's button: the editor stays open.
        sc.window?.close()
        XCTAssertNotNil(editor.window?.isVisible == true || !sc.presentsEditors ? editor : nil)
        try await loseDevice(rig)
        await assertEventually("the editor shows the device gone") {
            editor.devicePopup.titleOfSelectedItem == loc("settings.audio.systemOutputNone")
                && editor.problemLabel.stringValue == loc("settings.audio.systemOutputMissing")
                && editor.matrix.usable == 0
        }
        guard case .success = await engine.request(.restoreDevice()) else { return XCTFail("restore_device") }
        try await rig.advance(1.5)
        await assertEventually("the editor shows the device back") {
            editor.devicePopup.titleOfSelectedItem == system && editor.problemLabel.stringValue.isEmpty
                && editor.matrix.usable == 2
        }
    }

    /// ui-qa D2: an editor opened for the first time while its device is away shows its device
    /// pop-up's whole title at the editor's default width.
    func testAnEditorFirstOpenedWhileItsDeviceIsAwayShowsTheWholeDeviceTitle() async throws {
        let (rig, sc) = try await open()
        let system = String(format: loc("settings.audio.systemOutput"), device)
        try pick(system, in: try XCTUnwrap(sc.patchDevicePopups.first))
        await assertEventually { sc.model.patches.first?.mapping?.system == true }
        try await loseDevice(rig)
        await assertEventually { sc.model.devices.isEmpty }
        let editor = try await edit(in: sc)
        let popup = editor.devicePopup
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(popup.titleOfSelectedItem, loc("settings.audio.systemOutputNone"))
        XCTAssertLessThanOrEqual(
            try XCTUnwrap(popup.cell).cellSize.width, popup.bounds.width + 0.5, "the title is cut")
    }

    /// Without a device the matrix takes no clicks and says why.
    func testWithNoDeviceTheMatrixIsOffAndSaysWhy() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        try pick(loc("settings.audio.noDevice"), in: editor.devicePopup)
        await editor.editing?.value
        await assertEventually { !editor.matrix.isEnabled }
        XCTAssertTrue(editor.routingNote.stringValue.contains(loc("patchEditor.noDevice")))
        XCTAssertEqual(editor.matrix.deviceOutputs, 0, "no device: no device outputs")
        XCTAssertEqual(editor.matrix.routing.channels, nil)
        let sent = rig.wire.sent.count
        let box = editor.matrix.cellRect(row: 0, column: 0)
        try click(
            at: NSPoint(x: box.midX, y: box.midY), in: editor.matrix, window: try XCTUnwrap(editor.window), count: 2)
        await editor.editing?.value
        XCTAssertTrue(editor.crosspointField.isHidden, "no box opens for typing")
        XCTAssertEqual(rig.wire.sent.count, sent, "nothing sent")
        // Picked again in the editor, it is routed to the first outputs.
        try pick(device, in: editor.devicePopup)
        await editor.editing?.value
        await assertEventually { self.drawnLevels(editor) == [[0, nil], [nil, 0]] }
    }

    // MARK: Smallest sizes

    /// Checklist: the table and the editor at their smallest window sizes → no control is clipped or
    /// overlaps. Two patches, one with a long name and a missing device, so the warning line shows.
    func testTheTableAndTheEditorAtTheirSmallestSizesClipNothing() async throws {
        let (rig, sc) = try await open()
        await sc.model.addPatch()
        await sc.model.renamePatch(
            try XCTUnwrap(sc.model.patches.last?.id), to: String(repeating: "Long name ", count: 20))
        try await loseDevice(rig)
        await sc.model.refresh()
        sc.lastDrawn = nil
        sc.render()
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(
            window.frame.size,
            window.frameRect(forContentRect: NSRect(origin: .zero, size: window.contentMinSize)).size,
            "the long name did not widen it")
        assertNothingClippedOrOverlapping(in: sc.tabs.selectedTabViewItem?.view, "the Audio page")

        let editor = try await edit(row: 2, in: sc)
        let ew = try XCTUnwrap(editor.window)
        ew.setContentSize(PatchEditorWindowController.minSize)
        for tab in ["cueOutputs", "routing", "deviceOutputs"] {
            editor.tabs.selectTabViewItem(withIdentifier: tab)
            ew.contentView?.layoutSubtreeIfNeeded()
            XCTAssertEqual(ew.contentView?.frame.size, PatchEditorWindowController.minSize, tab)
            assertNothingClippedOrOverlapping(in: ew.contentView, "the editor's \(tab) tab")
        }
        editor.close()
    }

    /// The table at the default width shows a device's whole name; a large window widens the table
    /// (the device column takes the spare width) and keeps the limits' title with its fields; the
    /// rows do not move when the table grows a scroller.
    func testTheTableUsesTheWindowsWidthAndKeepsItsColumnsInPlace() async throws {
        let (_, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        window.contentView?.layoutSubtreeIfNeeded()
        /// The pop-up's own size is that of its longest item, not of the one it shows.
        func fits(_ popup: NSPopUpButton) -> Bool {
            let shown = NSPopUpButton(frame: .zero, pullsDown: false)
            shown.addItem(withTitle: popup.titleOfSelectedItem ?? "")
            return shown.cell!.cellSize.width <= popup.bounds.width + 0.5
        }
        XCTAssertFalse(sc.patchDevicePopups[0].titleOfSelectedItem?.isEmpty ?? true)
        XCTAssertTrue(fits(sc.patchDevicePopups[0]), "the whole device name shows at the default width")
        let narrow = sc.patchDevicePopups[0].bounds.width
        let editX = sc.patchEditButtons[0].convert(sc.patchEditButtons[0].bounds, to: nil).minX
        for _ in 0..<12 { await sc.model.addPatch() }
        await assertEventually { sc.patchEditButtons.count == 13 }
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(
            sc.patchEditButtons[0].convert(sc.patchEditButtons[0].bounds, to: nil).minX, editX, accuracy: 0.5,
            "a scroller does not move the rows")
        window.setContentSize(NSSize(width: 1300, height: 1000))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(sc.patchDevicePopups[0].bounds.width, narrow + 300, "the device column widens")
        let title = try XCTUnwrap(
            sc.maxLimitField.superview?.superview?.subviews.compactMap { $0 as? NSTextField }.first {
                $0.stringValue == loc("settings.audio.limits")
            })
        let titleX = title.convert(title.bounds, to: nil).minX
        let maxRow = sc.maxLimitField.convert(sc.maxLimitField.bounds, to: nil)
        let minRow = sc.minLimitField.convert(sc.minLimitField.bounds, to: nil)
        XCTAssertLessThan(maxRow.minX - titleX, 60, "the title stays over its fields")
        XCTAssertEqual(maxRow.minX, minRow.minX, accuracy: 0.5, "the two fields line up")
    }

    /// The editor's header (name, cue outputs, device) stays at the top left: at the default size, in
    /// a large window, and after the workspace enters Show Mode with the editor open.
    func testTheEditorsHeaderStaysAtTheTopLeft() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        let editor = try XCTUnwrap(wc.editPatch(patch))
        await editor.editing?.value
        let window = try XCTUnwrap(editor.window)
        func left() -> CGFloat {
            window.contentView?.layoutSubtreeIfNeeded()
            return editor.nameField.convert(editor.nameField.bounds, to: nil).minX
        }
        XCTAssertEqual(left(), 14, accuracy: 1)
        window.setContentSize(NSSize(width: 1400, height: 1000))
        XCTAssertEqual(left(), 14, accuracy: 1, "large window")
        window.setContentSize(PatchEditorWindowController.minSize)
        await wc.requestShowMode(true)
        await settle()
        editor.render()
        XCTAssertEqual(left(), 14, accuracy: 1, "after Show Mode")
        editor.close()
    }

    // MARK: Categories and pages

    /// Checklist: Workspace Settings → a list of categories on the left; picking one shows its pages
    /// on the right (a bar of its pages when it has more than one).
    func testSettingsListsCategoriesAndPickingOneShowsItsPages() async throws {
        let (_, sc) = try await open()
        let titles = (0..<sc.categoryTable.numberOfRows).compactMap {
            (sc.categoryTable.view(atColumn: 0, row: $0, makeIfNecessary: true) as? NSTableCellView)?.textField?
                .stringValue
        }
        XCTAssertEqual(titles, SettingsCategory.allCases.map { loc($0.titleKey) })
        sc.show(page: .general)
        XCTAssertEqual(sc.categoryTable.selectedRow, 0, "General is selected")
        XCTAssertFalse(sc.pageBar.isHidden)
        XCTAssertEqual(
            (0..<sc.pageBar.segmentCount).compactMap { sc.pageBar.label(forSegment: $0) },
            [loc(SettingsPage.general.titleKey), loc(SettingsPage.files.titleKey), loc(SettingsPage.display.titleKey)])
        sc.show(page: .audition)
        XCTAssertTrue(sc.pageBar.isHidden, "one page needs no bar")
        sc.show(page: .general)
        let network = try XCTUnwrap(SettingsCategory.allCases.firstIndex(of: .network))
        sc.categoryTable.selectRowIndexes(IndexSet(integer: network), byExtendingSelection: false)
        XCTAssertEqual(sc.shownPage, .network, "a category shows its first page")
        XCTAssertFalse(sc.pageBar.isHidden)
        XCTAssertEqual(
            (0..<sc.pageBar.segmentCount).compactMap { sc.pageBar.label(forSegment: $0) },
            [loc(SettingsPage.network.titleKey), loc(SettingsPage.osc.titleKey)])
        sc.pageBar.selectedSegment = 1
        _ = sc.pageBar.target?.perform(sc.pageBar.action, with: sc.pageBar)
        XCTAssertEqual(sc.shownPage, .osc)
        XCTAssertEqual(sc.categoryTable.selectedRow, network, "the category stays selected")
        let audio = try XCTUnwrap(SettingsCategory.allCases.firstIndex(of: .audio))
        sc.categoryTable.selectRowIndexes(IndexSet(integer: audio), byExtendingSelection: false)
        XCTAssertEqual(sc.shownPage, .audio)
        XCTAssertEqual(
            (0..<sc.pageBar.segmentCount).compactMap { sc.pageBar.label(forSegment: $0) },
            [loc(SettingsPage.audio.titleKey), loc(SettingsPage.audioInputs.titleKey)], "outputs, then inputs")
        // Back to the category on show keeps its page.
        sc.show(page: .osc)
        let again = IndexSet(integer: network)
        sc.categoryTable.selectRowIndexes(again, byExtendingSelection: false)
        XCTAssertEqual(sc.shownPage, .osc)
    }

    /// Flow "General, Files, Display": a segment of the bar over the General category shows its
    /// page, the settings on it are the show's, and each page's only notes are the short ones below.
    func testTheGeneralCategorysTabsShowTheirSettingsAndOnlyShortNotes() async throws {
        let (rig, sc) = try await open()
        sc.show(page: .general)
        func shown() throws -> NSView {
            sc.window?.contentView?.layoutSubtreeIfNeeded()
            return try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
        }
        func notes(_ v: NSView) -> [String] {
            var out: [String] = []
            if let f = v as? NSTextField, !f.isEditable, f.textColor == .secondaryLabelColor, !f.stringValue.isEmpty {
                out.append(f.stringValue)
            }
            for s in v.subviews { out += notes(s) }
            return out
        }
        func choose(_ segment: Int) {
            sc.pageBar.selectedSegment = segment
            _ = sc.pageBar.target?.perform(sc.pageBar.action, with: sc.pageBar)
        }
        XCTAssertTrue(sc.lockPlayheadCheck.isDescendant(of: try shown()))
        XCTAssertEqual(notes(try shown()), [loc("settings.general.openCue.note")])
        choose(1)
        XCTAssertTrue(sc.copyMediaCheck.isDescendant(of: try shown()))
        XCTAssertFalse(sc.lockPlayheadCheck.isDescendant(of: try shown()))
        XCTAssertEqual(
            notes(try shown()),
            [
                loc("settings.general.copyMedia.note"), loc("settings.general.backupAuto.note"),
                loc("settings.general.rotate.note"), String(format: loc("settings.general.backupsSize"), "0 bytes"),
            ])
        let copy = rig.store.isOn(.copyMediaOnAdd) == true
        sc.copyMediaCheck.performClick(nil)
        await assertEventually { rig.store.isOn(.copyMediaOnAdd) == !copy }
        choose(2)
        XCTAssertTrue(sc.activeTopCheck.isDescendant(of: try shown()))
        XCTAssertEqual(notes(try shown()), [])
        XCTAssertEqual(sc.shownPage, .display)
    }

    static func find(_ text: String, in view: NSView) -> NSTextField? {
        if let f = view as? NSTextField, f.stringValue == text { return f }
        for s in view.subviews { if let f = find(text, in: s) { return f } }
        return nil
    }

    /// The selected category reads in light and dark: its row, drawn, holds ink that contrasts with
    /// the selection behind it, and its label is in the middle of the row.
    func testTheSelectedCategoryReadsInLightAndDark() async throws {
        let (_, sc) = try await open()
        sc.show(page: .network)
        let table = sc.categoryTable
        for name in [NSAppearance.Name.aqua, .darkAqua] {
            sc.window?.appearance = NSAppearance(named: name)
            sc.window?.contentView?.layoutSubtreeIfNeeded()
            let row = table.selectedRow
            let rect = table.rect(ofRow: row)
            let rep = try XCTUnwrap(table.bitmapImageRepForCachingDisplay(in: rect))
            table.cacheDisplay(in: rect, to: rep)
            var lum: [CGFloat] = []
            for x in stride(from: 0, to: rep.pixelsWide, by: 2) {
                for y in 0..<rep.pixelsHigh {
                    if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) {
                        lum.append(0.3 * c.redComponent + 0.6 * c.greenComponent + 0.1 * c.blueComponent)
                    }
                }
            }
            XCTAssertGreaterThan((lum.max() ?? 0) - (lum.min() ?? 0), 0.3, "\(name): the label contrasts")
            let cell = try XCTUnwrap(table.view(atColumn: 0, row: row, makeIfNecessary: true) as? NSTableCellView)
            let label = try XCTUnwrap(cell.textField)
            XCTAssertEqual(label.frame.midY, cell.bounds.midY, accuracy: 1.5, "\(name): centred in its row")
        }
    }

    /// Checklist: the File menu's settings submenu opens each category directly: every page has an
    /// item, and opening a page shows it with its category selected.
    func testTheFileMenusSettingsSubmenuOpensEachCategoryDirectly() async throws {
        let file = try XCTUnwrap(MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.file") })
        let submenu = try XCTUnwrap(file.items.first { $0.title == loc("menu.file.workspaceSettings") }?.submenu)
        let window = try XCTUnwrap(
            submenu.items.first { $0.action == #selector(AppDelegate.showWorkspaceSettings(_:)) })
        XCTAssertEqual(window.keyEquivalent, ",")
        let categories = submenu.items.filter { $0.submenu != nil }
        XCTAssertEqual(categories.map(\.title), SettingsCategory.allCases.map { loc($0.titleKey) })
        let pages = categories.flatMap { $0.submenu?.items ?? [] }
        XCTAssertEqual(pages.compactMap { $0.representedObject as? String }, SettingsPage.allCases.map(\.rawValue))
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        addTeardownBlock { @MainActor in wc.settingsWindow.close() }
        for item in pages {
            let page = try XCTUnwrap((item.representedObject as? String).flatMap(SettingsPage.init))
            XCTAssertEqual(item.action, #selector(AppDelegate.showWorkspaceSettingsPage(_:)))
            await wc.showSettings(page: page).value
            XCTAssertEqual(wc.settingsWindow.shownPage, page)
            XCTAssertEqual(
                wc.settingsWindow.categoryTable.selectedRow,
                SettingsCategory.allCases.firstIndex(of: page.category), "\(page)")
        }
    }

    /// Checklist: Settings window at its smallest size → no page is clipped.
    func testEveryPageAtTheSmallestSizeClipsNothing() async throws {
        let (_, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        for page in SettingsPage.allCases {
            sc.show(page: page)
            window.contentView?.layoutSubtreeIfNeeded()
            assertNothingClippedOrOverlapping(in: sc.tabs.selectedTabViewItem?.view, "the \(page) page")
            let list = try XCTUnwrap(sc.categoryTable.enclosingScrollView)
            XCTAssertGreaterThanOrEqual(
                list.frame.height, sc.categoryTable.rect(ofRow: sc.categoryTable.numberOfRows - 1).maxY,
                "the category list shows every category")
            XCTAssertTrue(window.contentView?.bounds.contains(list.convert(list.bounds, to: nil)) == true)
            if !sc.pageBar.isHidden { assertNothingClippedOrOverlapping(in: sc.pageBar, "the page bar") }
            // The page keeps inside the window's right margin, and so does Done.
            let right = try XCTUnwrap(window.contentView?.bounds.maxX) - 12
            XCTAssertLessThanOrEqual(
                sc.tabs.convert(sc.tabs.bounds, to: nil).maxX, right + 0.5, "the \(page) page is inside the window")
            XCTAssertEqual(
                sc.doneButton.convert(sc.doneButton.bounds, to: nil).maxX, right, accuracy: 1,
                "Done at the right margin on the \(page) page")
        }
        // On General each unit sits just after its box, as QLab 5 lays the page out.
        sc.show(page: .general)
        window.contentView?.layoutSubtreeIfNeeded()
        let field = sc.panicField.convert(sc.panicField.bounds, to: nil)
        let unit = try XCTUnwrap(
            sc.panicField.superview?.subviews.compactMap { $0 as? NSTextField }.first {
                $0.stringValue == loc("settings.seconds") && abs($0.convert($0.bounds, to: nil).midY - field.midY) < 8
            })
        XCTAssertLessThan(unit.convert(unit.bounds, to: nil).minX - field.maxX, 20, "the unit beside the panic box")
    }

    /// A Video page laid out wide (its columns take the width they are given) does not hold the
    /// window wide: after a shrink every page is at the least size.
    func testNoPageHoldsTheWindowWideWhenItIsShrunk() async throws {
        let (_, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        // A window that is on screen keeps to the least size its constraints allow.
        window.orderFront(nil)
        for page in SettingsPage.allCases {
            window.setContentSize(NSSize(width: 1400, height: 900))
            sc.show(page: page)
            window.contentView?.layoutSubtreeIfNeeded()
            window.setContentSize(window.contentMinSize)
            // The columns are refitted when the table's frame changes, and laid out again (as the
            // run loop does).
            for _ in 0..<3 { window.contentView?.layoutSubtreeIfNeeded() }
            XCTAssertEqual(
                window.contentLayoutRect.width, window.contentMinSize.width, accuracy: 0.5,
                "the \(page) page lets the window narrow")
            let shown = try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
            for v in shown.subviews {
                XCTAssertLessThanOrEqual(
                    v.frame.maxX, shown.bounds.width + 0.5, "the \(page) page is laid out wider than the window")
            }
            assertNothingClippedOrOverlapping(in: shown, "the \(page) page")
        }
    }

    /// Network Outputs at the least window: every column, Interface and remove included, is inside
    /// the table's frame (Name and Address give up width), so nothing needs a scroller.
    func testTheNetworkTableFitsEveryColumnAtTheLeastWindow() async throws {
        let (_, sc) = try await open()
        for _ in 0..<3 { await sc.model.addNetworkPatch() }
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        sc.show(page: .network)
        sc.lastDrawn = nil
        sc.render()
        window.contentView?.layoutSubtreeIfNeeded()
        let clip = try XCTUnwrap(sc.networkGrid.enclosingScrollView?.contentView)
        XCTAssertFalse(sc.networkDeleteButtons.isEmpty)
        for v in sc.networkInterfacePopups + sc.networkTransportPopups + sc.networkDeleteButtons + sc.networkFields {
            let f = v.convert(v.bounds, to: clip)
            XCTAssertLessThanOrEqual(
                f.maxX, clip.bounds.width + 0.5, "\(v.accessibilityIdentifier()) is cut at the right")
        }
        XCTAssertEqual(window.contentLayoutRect.width, window.contentMinSize.width, accuracy: 0.5)
        // Every field is one line: a five-digit port is drawn whole, not wrapped.
        XCTAssertTrue(sc.networkFields.allSatisfy { $0.cell?.wraps == false && $0.cell?.isScrollable == true })
        // A long choice is cut in its middle, so the interface's name always shows.
        let popup = try XCTUnwrap(sc.networkInterfacePopups.first)
        XCTAssertEqual((popup.cell as? NSPopUpButtonCell)?.lineBreakMode, .byTruncatingMiddle)
    }

    /// The network table's remove button is centred on its row beside the fields.
    func testTheNetworkRemoveButtonIsCentredOnItsRow() async throws {
        let (_, sc) = try await open()
        await sc.model.addNetworkPatch()
        sc.show(page: .network)
        sc.lastDrawn = nil
        sc.render()
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let button = try XCTUnwrap(sc.networkDeleteButtons.first)
        let field = try XCTUnwrap(sc.networkFields.first)
        let b = button.convert(button.bounds, to: nil)
        let f = field.convert(field.bounds, to: nil)
        XCTAssertEqual(b.midY, f.midY, accuracy: 1, "the remove button is on the row's middle")
    }

    /// Audio Outputs at the least window: the device pop-up has more room than the name field, which
    /// is the narrow column.
    func testTheAudioTableGivesTheDeviceMoreThanTheNameAtTheLeastWindow() async throws {
        let (_, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        sc.show(page: .audio)
        sc.lastDrawn = nil
        sc.render()
        window.contentView?.layoutSubtreeIfNeeded()
        let name = try XCTUnwrap(sc.patchNameFields.first)
        let popup = try XCTUnwrap(sc.patchDevicePopups.first)
        XCTAssertEqual(name.frame.width, WorkspaceSettingsWindowController.patchNameWidth, accuracy: 0.5)
        XCTAssertGreaterThanOrEqual(popup.frame.width, 120, "the device keeps the room it needs")
        XCTAssertGreaterThan(popup.frame.width, name.frame.width)
    }

    /// The Network Outputs table heads the UDP/TCP column "Network", not "Type".
    func testTheNetworkTableHeadsItsProtocolColumnNetwork() async throws {
        let (_, sc) = try await open()
        sc.show(page: .network)
        let titles = (0..<sc.networkGrid.numberOfColumns).compactMap {
            (sc.networkGrid.cell(atColumnIndex: $0, rowIndex: 0).contentView as? NSTextField)?.stringValue
        }
        XCTAssertEqual(
            titles, ["", "Name", "Sends", "Network", "Interface", "Address", "Port", ""], "the grip's column first")
    }

    /// A stored interface this Mac lacks reads whole in the closed pop-up: its name and that it is missing.
    func testAMissingInterfaceReadsWholeInTheClosedPopUp() async throws {
        let (rig, sc) = try await open()
        await sc.model.addNetworkPatch()
        guard
            case .success = await rig.store.send(
                command: .setNetworkPatch(
                    try XCTUnwrap(rig.store.model?.networkPatches.first?.id), "interface", .string("en99")))
        else { return XCTFail("interface") }
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        sc.show(page: .network)
        await assertEventually { sc.networkInterfacePopups.first?.titleOfSelectedItem?.hasPrefix("en99") == true }
        sc.lastDrawn = nil
        sc.render()
        window.contentView?.layoutSubtreeIfNeeded()
        let popup = try XCTUnwrap(sc.networkInterfacePopups.first)
        let title = try XCTUnwrap(popup.titleOfSelectedItem)
        let wanted = (title as NSString).size(withAttributes: [.font: popup.font ?? NSFont.systemFont(ofSize: 13)])
            .width
        XCTAssertLessThanOrEqual(wanted + 30, popup.bounds.width, "\(title) fits the closed pop-up")
    }

    // MARK: Panic fade

    func testThePanicFadeShowsTheWorkspacesValue() async throws {
        let (_, sc) = try await open()
        XCTAssertEqual(sc.panicField.stringValue, "0.5", "settings.panic_duration of the show")
        XCTAssertEqual(sc.goIntervalField.stringValue, "0")
    }

    func testEditingThePanicFadeSendsTheSettingAndARangeErrorSendsNothing() async throws {
        let (rig, sc) = try await open()
        let ok = await sc.model.setPanicDuration("7.5")
        XCTAssertTrue(ok)
        let sent = try XCTUnwrap(commands(rig).last)
        XCTAssertEqual(sent["type"]?.stringValue, "set_workspace_setting")
        XCTAssertEqual(sent["setting"]?["type"]?.stringValue, "panic_duration")
        XCTAssertEqual(sent["setting"]?["value"]?.doubleValue, 7.5)
        XCTAssertEqual(sc.model.panicDuration, 7.5, "the engine stored it")

        let count = commands(rig).count
        for bad in ["61", "-1", "abc", "", "nan"] {
            let accepted = await sc.model.setPanicDuration(bad)
            XCTAssertFalse(accepted, bad)
        }
        XCTAssertEqual(commands(rig).count, count, "nothing out of range is sent")
        XCTAssertEqual(sc.model.panicDuration, 7.5)
        sc.render()
        XCTAssertEqual(sc.messageLabel.stringValue, sc.model.rangeText(0...60))
    }

    func testTheGoIntervalSendsItsOwnSetting() async throws {
        let (rig, sc) = try await open()
        let ok = await sc.model.setMinGoInterval("1.5")
        XCTAssertTrue(ok)
        XCTAssertEqual(commands(rig).last?["setting"]?["type"]?.stringValue, "min_go_interval")
        XCTAssertEqual(sc.model.minGoInterval, 1.5, "the engine stored it")
        let tooLong = await sc.model.setMinGoInterval("11")
        XCTAssertFalse(tooLong)
    }

    // MARK: Patch levels and volume limits (PB-11)

    private let intro = TestSnapshots.intro
    private let fadeCue: ModelID = "00000000-0000-0000-0000-00000000000b"

    /// The demo show with its Intro cue routed file channels 1 and 2 to outputs 1 and 2 (so it sounds on
    /// both) and, when given, a global master (a file of the old format), Intro's master level and
    /// the Fade cue's master level.
    private func sounding(globalMaster: Double? = nil, introMaster: Double? = nil, fadeMaster: Double? = nil)
        -> (URL) throws -> Void
    {
        let intro = intro
        let fadeCue = fadeCue
        return { url in
            try editShow(url.appendingPathComponent("Demo.openlab")) { ws in
                if let globalMaster, var settings = ws["settings"] {
                    settings.set("master_db", .double(globalMaster))
                    ws.set("settings", settings)
                }
                guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue else {
                    return
                }
                for i in cues.indices {
                    guard var kind = cues[i]["kind"], var levels = kind["levels"] else { continue }
                    if cues[i]["id"]?.stringValue == intro.raw {
                        levels.set(
                            "crosspoints",
                            .array(
                                (0..<2).map {
                                    .object([
                                        "input": .int(Int64($0)), "output": .int(Int64($0)), "db": .double(0),
                                        "mute": .bool(false),
                                    ])
                                }))
                        if let introMaster { levels.set("master_db", .double(introMaster)) }
                    } else if cues[i]["id"]?.stringValue == fadeCue.raw, let fadeMaster {
                        levels.set("master_db", .double(fadeMaster))
                    } else {
                        continue
                    }
                    kind.set("levels", levels)
                    cues[i].set("kind", kind)
                }
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
            }
        }
    }

    /// Types `text` into `field` and ends the editing, as a user does with Return.
    func type(_ text: String, into field: NSTextField) throws {
        let window = try XCTUnwrap(field.window)
        window.makeFirstResponder(field)
        let editor = try XCTUnwrap(field.currentEditor(), "the field is being edited")
        editor.string = text
        (field.delegate as? NSTextFieldDelegate)?.controlTextDidChange?(
            Notification(name: NSControl.textDidChangeNotification, object: field))
        window.makeFirstResponder(nil)
    }

    /// A press and release at `point` of `view` (its own coordinates), sent to the window, which need
    /// not be key or frontmost; `count` 2 is the second click of a double-click.
    private func click(at point: NSPoint, in view: NSView, window: NSWindow, count: Int = 1) throws {
        let at = view.convert(point, to: nil)
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            let event = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                    context: nil, eventNumber: 0, clickCount: count, pressure: 1))
            if type == .leftMouseDown { view.mouseDown(with: event) } else { view.mouseUp(with: event) }
        }
    }

    /// Double-clicks the routing box of cue output `row` and device output `column` (from 0) and
    /// types `text` in it, ended as Return ends it.
    private func typeCrosspoint(_ text: String, row: Int, column: Int, in editor: PatchEditorWindowController) throws {
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        let window = try XCTUnwrap(editor.window)
        let box = editor.matrix.boxRect(row: row, column: column)
        try click(at: NSPoint(x: box.midX, y: box.midY), in: editor.matrix, window: window)
        try click(at: NSPoint(x: box.midX, y: box.midY), in: editor.matrix, window: window, count: 2)
        XCTAssertFalse(editor.crosspointField.isHidden, "the box opened for typing")
        XCTAssertTrue(editor.matrix.bounds.contains(editor.crosspointField.frame), "the box is on the matrix")
        // The box has the keyboard already: typed into as it is, then ended as Return ends it.
        let fieldEditor = try XCTUnwrap(editor.crosspointField.currentEditor(), "the box is being edited")
        fieldEditor.string = text
        editor.crosspointField.delegate?.controlTextDidChange?(
            Notification(name: NSControl.textDidChangeNotification, object: editor.crosspointField))
        window.makeFirstResponder(nil)
    }

    /// The level each box of the editor's matrix draws, row by row (nil: not routed there).
    private func drawnLevels(_ editor: PatchEditorWindowController) -> [[Double?]] {
        editor.matrix.rowLabels.indices.map { o in
            (0..<editor.matrix.deviceOutputs).map { d in editor.matrix.routing.level(o, d) }
        }
    }

    /// The crosspoints the engine holds for the patch, as `[output, device output, dB]`.
    private func crosspoints(_ rig: Rig, of id: ModelID? = nil) -> [[Double]] {
        let p = rig.store.model?.patches.first { $0.id == (id ?? patch) }
        return (p?.raw["crosspoints"]?.arrayValue ?? []).map { c in
            ["output", "device_output", "db"].map { c[$0]?.doubleValue ?? .nan }
        }
    }

    /// The device-output entries the engine holds for the patch, as `[device output, dB, muted]`.
    private func deviceOutputs(_ rig: Rig, of id: ModelID? = nil) -> [[Double]] {
        let p = rig.store.model?.patches.first { $0.id == (id ?? patch) }
        return (p?.raw["device_outputs"]?.arrayValue ?? []).map { e in
            var muted = 0.0
            if case .bool(true) = e["mute"] { muted = 1 }
            return [e["device_output"]?.doubleValue ?? .nan, e["level_db"]?.doubleValue ?? .nan, muted]
        }
    }

    /// A device output's strip: its fader sends the device output's level, as the level box does, and
    /// its mute toggle the device output's mute; the main strip's fader sends the patch's main level.
    /// The Device Outputs page lists the outputs and holds neither.
    func testTheStripsOverTheColumnsSendTheDeviceOutputLevelAndMute() async throws {
        let (rig, sc) = try await open()
        let editor = try await edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(editor.deviceFaders.count, 2)
        // Each strip sits over its crosspoint column and above the grid's rows.
        for d in 0..<2 {
            let cell = editor.matrix.cellRect(row: 0, column: d)
            for v in [editor.deviceFaders[d], editor.deviceFields[d]] as [NSView] {
                XCTAssertEqual(v.frame.midX, cell.midX, accuracy: 0.5, "strip \(d + 1) is over its column")
            }
            // M and S are a pair centred on the column.
            XCTAssertEqual(
                editor.deviceMutes[d].frame.union(editor.deviceSolos[d].frame).midX, cell.midX, accuracy: 0.5,
                "strip \(d + 1)'s M and S are over its column")
            let strip: [NSView] = [
                editor.deviceFaders[d], editor.deviceMutes[d], editor.deviceSolos[d], editor.deviceFields[d],
            ]
            for v in strip {
                XCTAssertLessThan(v.frame.maxY, PatchRoutingView.headerH)
            }
            XCTAssertLessThan(editor.deviceFaders[d].frame.maxY, editor.deviceMutes[d].frame.minY, "fader, then mute")
            XCTAssertLessThan(editor.deviceMutes[d].frame.maxY, editor.deviceFields[d].frame.minY, "then the box")
        }
        XCTAssertEqual(
            editor.mainFader.frame.midX, editor.outputFields[0].frame.midX, accuracy: 4, "main is over inputs")
        XCTAssertTrue(editor.deviceTitles.allSatisfy { $0.superview != nil })

        editor.deviceFaders[1].doubleValue = -6
        editor.deviceFaders[1].sendAction(editor.deviceFaders[1].action, to: editor.deviceFaders[1].target)
        await assertEventually { self.deviceOutputs(rig) == [[1, -6, 0]] }
        editor.deviceMutes[0].performClick(nil)
        await assertEventually { self.deviceOutputs(rig).contains([0, 0, 1]) }
        await assertEventually { editor.matrix.routing.deviceOutput(0).mute }
        await assertEventually { editor.deviceMutes[0].state == .on }
        editor.mainFader.doubleValue = -3
        editor.mainFader.sendAction(editor.mainFader.action, to: editor.mainFader.target)
        await assertEventually { self.patchLevels(rig).main == -3 }
    }

    /// The settings window and the patch editor opened from its Edit button, on a show that is playing
    /// Intro through the patch, with the meters on.
    private func playing(_ edit: @escaping (URL) throws -> Void) async throws -> (
        Rig, WorkspaceSettingsWindowController, PatchEditorWindowController
    ) {
        // Whether a window counts as covered is the host's occlusion state, which a headless
        // runner reports late and differently each run.
        let shipped = MeterView.defaultWindowIsCovered
        MeterView.defaultWindowIsCovered = { _, _ in false }
        addTeardownBlock { @MainActor in MeterView.defaultWindowIsCovered = shipped }
        let (rig, sc) = try await open(edit: edit)
        let editor = try await self.edit(in: sc)
        editor.tabs.selectTabViewItem(withIdentifier: "routing")
        editor.meter.updateLive()
        guard case .success = await rig.store.transport(.start(cue: intro)) else { throw TestEngineError.notConnected }
        try await rig.advance(1)
        return (rig, sc, editor)
    }

    /// The loudest peak the engine reported for the patch's output `channel` over the next second of
    /// device time, read as each report arrives (the meter's own display timer lets a level fall).
    private func peak(_ rig: Rig, channel: Int) async throws -> Float {
        // A change ramps in over a few blocks: the first half second is let go by.
        try await rig.advance(0.5)
        rig.wire.resetDevicePeaks()
        for _ in 0..<5 { try await rig.advance(0.1) }
        let peaks = rig.wire.devicePeaks[patch] ?? []
        return peaks.indices.contains(channel) ? peaks[channel] : 0
    }

    /// The loudest the patch editor's meter drew for cue output `row` (from 0) over the next half
    /// second of device time, read as each report arrives.
    private func rowPeak(_ rig: Rig, row: Int) async throws -> Float {
        try await rig.advance(0.5)
        rig.store.meters.reset()
        var loudest: Float = 0
        for _ in 0..<5 {
            try await rig.advance(0.1)
            rig.store.meters.tick(0)
            loudest = max(loudest, rig.store.meters.level(.output(patch), channel: row))
        }
        return loudest
    }

    private func patchLevels(_ rig: Rig) -> (main: Double?, outputs: [Double]) {
        let patch = rig.store.model?.patches.first
        return (
            patch?.raw["master_db"]?.doubleValue,
            (patch?.raw["outputs"]?.arrayValue ?? []).compactMap { $0["level_db"]?.doubleValue }
        )
    }

    private func cueMaster(_ rig: Rig, _ id: ModelID) -> Double? {
        rig.store.model?.cue(id)?.raw["kind"]?["levels"]?["master_db"]?.doubleValue
    }

    private func texts(_ view: NSView?) -> [String] {
        guard let view else { return [] }
        var out = view.subviews.flatMap { texts($0) }
        if let field = view as? NSTextField, !field.isHiddenOrHasHiddenAncestor { out.append(field.stringValue) }
        if let button = view as? NSButton { out.append(button.title) }
        if let tabs = view as? NSTabView { out += tabs.tabViewItems.flatMap { [$0.label] + texts($0.view) } }
        return out
    }

    func testTheMainFaderChangesWhatPlays() async throws {
        let (rig, _, editor) = try await playing(sounding())
        let before = try await peak(rig, channel: 0)
        XCTAssertGreaterThan(before, 0.05, "Intro is sounding through the patch")
        try type("-12", into: editor.mainField)
        await assertEventually { self.patchLevels(rig).main == -12 }
        await assertEventually { editor.mainField.stringValue == "-12.0" }
        let after = try await peak(rig, channel: 0)
        XCTAssertEqual(Double(after), Double(before) * pow(10, -12 / 20), accuracy: Double(before) * 0.1)
        XCTAssertEqual(cueMaster(rig, intro), 0, "the cue's own levels are untouched")
        XCTAssertEqual(rig.store.cueStates[intro]?.state, .running, "the cue stays playing")
    }

    func testACueOutputLevelSilencesThatOutputAndLeavesTheOther() async throws {
        let (rig, _, editor) = try await playing(sounding())
        let before = try await peak(rig, channel: 0)
        try type("-inf", into: editor.outputFields[1])
        await assertEventually { self.patchLevels(rig).outputs == [0, -120] }
        await assertEventually { editor.outputFields[1].stringValue == "-inf" }
        let silent = try await peak(rig, channel: 1)
        let kept = try await peak(rig, channel: 0)
        XCTAssertEqual(silent, 0, accuracy: 0.0001)
        XCTAssertEqual(Double(kept), Double(before), accuracy: Double(before) * 0.1)
    }

    func testTheLevelsAndNamesSurviveSaveAndReopen() async throws {
        let (rig, sc, editor) = try await playing(sounding())
        try type("-6", into: editor.mainField)
        try type("-3", into: editor.outputFields[1])
        editor.tabs.selectTabViewItem(withIdentifier: "cueOutputs")
        try type("Left", into: editor.outputNameFields[0])
        await assertEventually { self.patchLevels(rig).outputs == [0, -3] && self.patchLevels(rig).main == -6 }
        await assertEventually { sc.model.outputNames(of: self.patch) == ["Left", ""] }
        guard case .success = await rig.store.save() else { return XCTFail("save") }
        let path = try XCTUnwrap(rig.store.document?.path)
        let doc = try XCTUnwrap(rig.doc)
        guard case .success = await rig.testEngine.app.send({ .close(id: $0, doc: doc, discardChanges: false) }) else {
            return XCTFail("close")
        }
        guard case .success(let ok) = await rig.testEngine.request(.open(path: path, recovery: nil)),
            case .opened(let reopenedDoc)? = ok.data
        else { return XCTFail("reopen") }
        let reopened = Rig(engine: rig.testEngine, workspace: reopenedDoc)
        guard await reopened.connect() else { return XCTFail("reconnect") }
        let again = WorkspaceSettingsWindowController(store: reopened.store)
        await again.present().value
        let editorAgain = try await edit(in: again)
        await assertEventually { editorAgain.mainField.stringValue == "-6.0" }
        XCTAssertEqual(editorAgain.outputFields.map(\.stringValue), ["0.0", "-3.0"])
        XCTAssertEqual(editorAgain.outputNameFields.map(\.stringValue), ["Left", ""])
    }

    func testTheWorkspaceLimitsFieldsClampTypedLevelsAndRefuseOutOfRangeLimits() async throws {
        let (rig, sc, editor) = try await playing(sounding())
        XCTAssertEqual(sc.maxLimitField.stringValue, "12")
        XCTAssertEqual(sc.minLimitField.stringValue, "-60")
        let before = try await peak(rig, channel: 0)
        try type("0", into: sc.maxLimitField)
        await assertEventually { sc.model.limits.max == 0 }
        try type("+6", into: editor.mainField)
        await assertEventually { editor.mainField.stringValue == "0.0" }
        XCTAssertEqual(patchLevels(rig).main, 0)
        let after = try await peak(rig, channel: 0)
        XCTAssertLessThanOrEqual(Double(after), Double(before) * 1.1, "nothing louder is rendered")
        // Out of range: refused, the old value stays.
        let sent = commands(rig).count
        try type("-31", into: sc.maxLimitField)
        try type("-39", into: sc.minLimitField)
        try type("-181", into: sc.minLimitField)
        await assertEventually { sc.maxLimitField.stringValue == "0" && sc.minLimitField.stringValue == "-60" }
        XCTAssertEqual(commands(rig).count, sent, "nothing out of range is sent")
        XCTAssertEqual(sc.messageLabel.stringValue, loc("settings.audio.limitOutOfRange"))
        // Inside the range they are taken.
        try type("-180", into: sc.minLimitField)
        await assertEventually { sc.model.limits.min == -180 }
    }

    func testLoweringTheMaximumPullsCueAndFadeLevelsDown() async throws {
        let (rig, sc, _) = try await playing(sounding(introMaster: 6, fadeMaster: 6))
        XCTAssertEqual(cueMaster(rig, intro), 6)
        XCTAssertEqual(cueMaster(rig, fadeCue), 6)
        try type("0", into: sc.maxLimitField)
        await assertEventually { self.cueMaster(rig, self.intro) == 0 }
        XCTAssertEqual(cueMaster(rig, fadeCue), 0, "a Fade aimed above 0 ends at 0")
        // One undo gives it all back.
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually { self.cueMaster(rig, self.intro) == 6 }
        XCTAssertEqual(cueMaster(rig, fadeCue), 6)
        XCTAssertEqual(sc.model.limits.max, 12)
    }

    func testThereIsNoGlobalMaster() async throws {
        let (rig, sc, editor) = try await playing(sounding(globalMaster: -2))
        XCTAssertNil(rig.store.model?.settings["master_db"], "the old file's master is gone from the model")
        let shown = texts(sc.window?.contentView) + texts(editor.window?.contentView)
        XCTAssertFalse(shown.contains { $0.localizedCaseInsensitiveContains("master") }, "\(shown)")
        // It plays as the file's levels say: the tone at its own level, not 2 dB down.
        let level = try await peak(rig, channel: 0)
        XCTAssertEqual(Double(level), 3000.0 / 32768, accuracy: 0.003)
    }

    // MARK: The patch editor during a show

    /// A real key press, as the window receives it.
    private func press(_ chars: String, keyCode: UInt16, in window: NSWindow) throws {
        window.sendEvent(
            try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: chars,
                    charactersIgnoringModifiers: chars, isARepeat: false, keyCode: keyCode)))
    }

    func testOpeningThePatchEditorFocusesNoFieldAndSpaceEditsNoLevel() async throws {
        let (rig, _, editor) = try await playing(sounding())
        let window = try XCTUnwrap(editor.window)
        editor.present()
        XCTAssertNil(editor.mainField.currentEditor(), "no caret in the main box")
        XCTAssertNil(editor.nameField.currentEditor(), "nor in the name")
        XCTAssertFalse(window.firstResponder is NSText, "\(String(describing: window.firstResponder))")
        // The GO habit, with nothing focused.
        try press(" ", keyCode: 49, in: window)
        window.makeFirstResponder(nil)
        await settle()
        XCTAssertEqual(editor.mainField.stringValue, "0.0")
        XCTAssertEqual(patchLevels(rig).main, 0, "the patch is not silenced")
        let sounding = try await peak(rig, channel: 0)
        XCTAssertGreaterThan(sounding, 0.05, "and still sounds")
    }

    func testSpaceInAFocusedLevelBoxLeavesTheLevelAlone() async throws {
        let (rig, _, editor) = try await playing(sounding())
        let window = try XCTUnwrap(editor.window)
        // Clicked into, then Space: the text is replaced with a blank, and leaving it is no change.
        window.makeFirstResponder(editor.mainField)
        editor.mainField.currentEditor()?.selectAll(nil)
        try press(" ", keyCode: 49, in: window)
        XCTAssertEqual(editor.mainField.currentEditor()?.string, " ", "the key reached the field")
        let sent = commands(rig).count
        window.makeFirstResponder(nil)
        await assertEventually { editor.mainField.stringValue == "0.0" }
        XCTAssertEqual(commands(rig).count, sent, "a blank sends nothing")
        XCTAssertEqual(patchLevels(rig).main, 0)
        // Text that is not a number is still -inf (QLab 5 manual p. 200).
        try type("x", into: editor.mainField)
        await assertEventually { self.patchLevels(rig).main == -120 }
        await assertEventually { editor.mainField.stringValue == "-inf" }
    }

    /// Emptied is -inf, as in QLab (manual p. 204).
    func testAnEmptiedLevelBoxInThePatchEditorIsSilence() async throws {
        let (rig, _, editor) = try await playing(sounding())
        try type("", into: editor.mainField)
        await assertEventually { self.patchLevels(rig).main == -120 }
        await assertEventually { editor.mainField.stringValue == "-inf" }
    }

    func testALevelTypedBetweenALowMinimumAndSilenceIsSilent() async throws {
        let (rig, sc, editor) = try await playing(sounding())
        try type("-180", into: sc.minLimitField)
        await assertEventually { sc.model.limits.min == -180 }
        try type("-150", into: editor.mainField)
        await assertEventually { self.patchLevels(rig).main == -120 }
        await assertEventually { editor.mainField.stringValue == "-inf" }
        XCTAssertEqual(LevelText.clamp(-150, limits: sc.model.limits), LevelText.silence)
        // A level above silence is a level, however low the minimum.
        try type("-100", into: editor.mainField)
        await assertEventually { self.patchLevels(rig).main == -100 }
    }

    /// Each drag of the main fader is its own undo step.
    func testEachDragOfThePatchFaderIsItsOwnUndoStep() async throws {
        let (rig, _, editor) = try await playing(sounding())
        func drag(to values: [Double]) async {
            editor.mainFader.onGestureBegin?()
            for v in values {
                editor.mainFader.doubleValue = v
                _ = editor.mainFader.target?.perform(editor.mainFader.action, with: editor.mainFader)
            }
            await assertEventually { self.patchLevels(rig).main == values.last }
            editor.mainFader.onGestureEnd?()
        }
        await drag(to: [-1, -2, -3])
        await drag(to: [-7, -8])
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually { self.patchLevels(rig).main == -3 }
        await assertEventually { editor.mainField.stringValue == "-3.0" }
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually { self.patchLevels(rig).main == 0 }
    }

    /// An edit that does not take says so; the old level stays on show.
    func testALevelTheEngineDoesNotTakeSaysSoAndTheOldOneStays() async throws {
        let (rig, _, editor) = try await playing(sounding())
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        rig.client.stop()
        try type("-12", into: editor.mainField)
        await assertEventually { !editor.messageLabel.stringValue.isEmpty }
        XCTAssertTrue(
            editor.messageLabel.stringValue.contains(loc("error.common.notConnected")),
            editor.messageLabel.stringValue)
        XCTAssertEqual(editor.mainField.stringValue, "0.0")
    }

    func testThePatchEditorClosesWithItsWorkspace() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        await wc.showSettings().value
        let editor = try await edit(in: wc.settingsWindow)
        XCTAssertTrue(editor.window?.isVisible == true)
        wc.window?.close()
        XCTAssertFalse(editor.window?.isVisible == true, "no dead window left behind")
        XCTAssertFalse(wc.settingsWindow.window?.isVisible == true)
    }

    func testClosingTheSettingsControllerClosesThePatchEditor() async throws {
        let (_, sc) = try await open()
        let editor = try await edit(in: sc)
        sc.close()
        XCTAssertFalse(editor.window?.isVisible == true)
    }

    func testARemovedPatchClosesItsEditor() async throws {
        let (_, sc) = try await open()
        await sc.model.addPatch()
        let editor = try await edit(row: 2, in: sc)
        sc.patchRemoveButtons[1].performClick(nil)
        await assertEventually { editor.window?.isVisible != true }
    }

    func testWithoutAnEngineNothingCanBeChanged() async throws {
        let rig = try Rig.offline()
        let sc = WorkspaceSettingsWindowController(store: rig.store)  // never connected
        await sc.present().value
        XCTAssertFalse(sc.model.loaded)
        XCTAssertTrue(sc.patchDevicePopups.allSatisfy { !$0.isEnabled })
        XCTAssertFalse(sc.messageLabel.stringValue.isEmpty)
    }
}

/// AUD-07: the patch editor's routing logic, with no engine: what a box shows, what typing in it
/// sends, and what copying, defaults and Unmute All send.
@MainActor
final class PatchRoutingTests: XCTestCase {
    private let id = ModelID("00000000-0000-0000-0000-000000000001")

    private func routing(channels: [Int]?, crosspoints: [(Int, Int, Double)] = [], outputs: Int = 2)
        -> PatchRouting
    {
        var r = PatchRouting()
        r.outputs = Array(repeating: PatchRouting.CueOutput(), count: outputs)
        r.channels = channels
        for (o, d, db) in crosspoints { r.crosspoints[.init(output: o, deviceOutput: d)] = db }
        return r
    }

    func testABoxShowsTheCrosspointElseTheMappingsZeroElseNothing() {
        let r = routing(channels: [0, 1], crosspoints: [(0, 0, -120), (0, 2, -6)])
        XCTAssertNil(r.level(0, 0), "a silent crosspoint overrides the mapping")
        XCTAssertEqual(r.level(0, 2), -6)
        XCTAssertEqual(r.level(1, 1), 0, "the mapping's 0 dB")
        XCTAssertNil(r.level(1, 0))
        XCTAssertEqual(r.namedDeviceOutputs, 3)
        XCTAssertEqual(r.feeders(of: 1), [1])
        XCTAssertNil(routing(channels: nil).level(0, 0), "no device: nothing routed")
    }

    /// Only routing that sends something names a device output: a silent crosspoint, or one of a cue
    /// output the patch no longer has, draws no column past the device and no note (the engine
    /// raises no warning for them either).
    func testOnlyRoutedCrosspointsOfCueOutputsThePatchHasNameDeviceOutputs() {
        XCTAssertEqual(routing(channels: [0, 1], crosspoints: [(0, 5, -120)]).namedDeviceOutputs, 2)
        XCTAssertEqual(routing(channels: [0, 1], crosspoints: [(2, 5, 0)]).namedDeviceOutputs, 2)
        XCTAssertEqual(routing(channels: [0, 1], crosspoints: [(1, 5, -6)]).namedDeviceOutputs, 6)
        var muted = routing(channels: [0, 1])
        muted.deviceOutputs[3] = .init(level: 0, mute: true)
        XCTAssertEqual(muted.namedDeviceOutputs, 4, "a device output's own setting names it")
    }

    func testTypingSendsOnlyWhatChangesAndKeepsTheListShort() {
        let r = routing(channels: [0, 1], crosspoints: [(0, 2, -6)])
        XCTAssertEqual(r.typed(-6, output: 0, deviceOutput: 2), nil, "the same level: nothing")
        XCTAssertEqual(r.typed(-3, output: 0, deviceOutput: 2), .some(-3))
        XCTAssertEqual(
            r.typed(-120, output: 0, deviceOutput: 2), .some(nil), "emptied off the mapping: out of the list")
        XCTAssertEqual(r.typed(0, output: 0, deviceOutput: 0), nil, "the mapping's own level: nothing")
        XCTAssertEqual(r.typed(-120, output: 0, deviceOutput: 0), .some(-120), "the mapped pair silenced")
        XCTAssertEqual(r.typed(-200, output: 1, deviceOutput: 3), nil, "silence where nothing goes: nothing")
        let listed = routing(channels: [0, 1], crosspoints: [(0, 0, -6)])
        XCTAssertEqual(listed.typed(0, output: 0, deviceOutput: 0), .some(nil), "back to the mapping")
    }

    /// Copying gives the target the routing the source has, whichever device outputs each machine
    /// maps their cue outputs to; a cue output only the target has keeps its routing.
    func testCopyingReproducesTheSourcesRoutingOverTheTargetsMapping() {
        let source = routing(channels: [2, 3], crosspoints: [(0, 0, -6)])
        let target = routing(channels: [0, 1], crosspoints: [(2, 5, -1)], outputs: 3)
        let copied = target.crosspoints(copying: source)
        var after = target
        after.crosspoints = copied
        for o in 0..<2 {
            for d in 0..<6 { XCTAssertEqual(after.level(o, d), source.level(o, d), "\(o)→\(d)") }
        }
        XCTAssertEqual(after.level(2, 5), -1, "kept")
    }

    func testCopyDefaultsAndUnmuteAreOneStepEachAndNothingWhenNothingChanges() throws {
        var r = routing(channels: [0, 1])
        let raw: JSONValue = .object(["outputs": .array([.object(["name": .string("L")]), .object([:])])])
        XCTAssertNil(r.defaultsCommands(id, raw: raw), "already the defaults")
        XCTAssertNil(r.unmuteCommands(id, raw: raw), "nothing muted")
        r.master = -3
        r.outputs[1].mute = true
        r.deviceOutputs[1] = .init(level: -6, mute: true)
        r.crosspoints[.init(output: 0, deviceOutput: 1)] = -6
        let unmute = try XCTUnwrap(r.unmuteCommands(id, raw: raw)).json
        XCTAssertEqual(unmute["type"]?.stringValue, "transaction")
        let parts = unmute["commands"]?.arrayValue ?? []
        XCTAssertEqual(parts.map { $0["property"]?["type"]?.stringValue }, ["outputs", "device_outputs"])
        XCTAssertEqual(parts[0]["property"]?["value"]?.arrayValue?.first?["name"]?.stringValue, "L", "names stay")
        XCTAssertEqual(
            parts[1]["property"]?["value"],
            .array([.object(["device_output": .int(1), "level_db": .double(-6), "mute": .bool(false)])]))
        let defaults = try XCTUnwrap(r.defaultsCommands(id, raw: raw)).json
        XCTAssertEqual(
            defaults["commands"]?.arrayValue?.map { $0["property"]?["type"]?.stringValue },
            ["master_db", "outputs", "crosspoints", "device_outputs"])
    }

    /// AUD-16: Clear Mutes, Copy and Defaults change the routing alone: the effects and pairs of the
    /// patch's own cue outputs and device outputs stay, a field this app does not know too, and the
    /// other patch's do not come over.
    func testCopyDefaultsAndUnmuteKeepTheEffectsAndPairsOfTheEditedPatch() throws {
        let effects: JSONValue = .array([.object(["id": .string("own"), "kind": .string("eq")])])
        func patch(_ level: Double, _ mute: Bool, _ extra: [String: JSONValue], device: Int64) -> JSONValue {
            let output: [String: JSONValue] = [
                "level_db": .double(level), "mute": .bool(mute), "polarity_inverted": .bool(false),
            ]
            let entry: [String: JSONValue] = [
                "device_output": .int(device), "level_db": .double(level), "mute": .bool(mute),
            ]
            return .object([
                "master_db": .double(0), "outputs": .array([.object(output.merging(extra) { $1 }), .object(output)]),
                "device_outputs": .array([.object(entry.merging(extra) { $1 })]),
            ])
        }
        let own: [String: JSONValue] = ["effects": effects, "channels": .int(2), "later": .bool(true)]
        let raw = patch(-6, true, own, device: 1)
        let theirs: [String: JSONValue] = ["effects": .array([.object(["id": .string("theirs")])])]
        let source = PatchRouting(patch: patch(-3, true, theirs, device: 0), mapping: nil)
        let r = PatchRouting(patch: raw, mapping: nil)
        let commands = [
            ("unmute", r.unmuteCommands(id, raw: raw), [1]), ("defaults", r.defaultsCommands(id, raw: raw), [1]),
            ("copy", r.copyCommands(id, from: source, raw: raw), [0, 1]),
        ]
        for (name, command, listed) in commands {
            let sent = try XCTUnwrap(command, name).json["commands"]?.arrayValue ?? []
            func value(_ type: String) -> [JSONValue] {
                sent.first { $0["property"]?["type"]?.stringValue == type }?["property"]?["value"]?.arrayValue ?? []
            }
            let output = try XCTUnwrap(value("outputs").first, name)
            let devices = value("device_outputs")
            XCTAssertEqual(devices.map { $0["device_output"]?.doubleValue }, listed.map { Double($0) as Double? }, name)
            let device = try XCTUnwrap(devices.last, name)
            for entry in [output, device] {
                for (key, kept) in own { XCTAssertEqual(entry[key], kept, "\(name) \(key)") }
            }
            XCTAssertEqual(device["mute"], .bool(false), name)
            if name == "copy" { XCTAssertNil(devices[0]["effects"], "the other patch's effects stay there") }
        }
        // Listed for its effects alone, a device output is at its defaults: nothing to send.
        let quiet = patch(0, false, own, device: 1)
        XCTAssertNil(PatchRouting(patch: quiet, mapping: nil).defaultsCommands(id, raw: quiet))
    }
}

@MainActor
extension XCTestCase {
    /// Every visible control under `root` lies inside the visible part of each view that holds it, and
    /// no two controls of one container overlap.
    func assertNothingClippedOrOverlapping(in root: NSView?, _ what: String) {
        guard let root else { return XCTFail("no \(what)") }
        var controls: [NSView] = []
        func walk(_ v: NSView) {
            if v.isHiddenOrHasHiddenAncestor { return }
            if v is NSControl, !(v is NSScroller), v.frame.width > 0 { controls.append(v) }
            // What a scroll view scrolls is reached by scrolling: its own clip view is not checked.
            if v is NSClipView { return }
            v.subviews.forEach(walk)
        }
        walk(root)
        XCTAssertFalse(controls.isEmpty, what)
        for c in controls {
            var view: NSView? = c.superview
            let frame = c.convert(c.bounds, to: nil)
            while let v = view, v !== root.superview {
                let visible = v.convert(v.visibleRect, to: nil)
                XCTAssertTrue(
                    visible.insetBy(dx: -0.5, dy: -0.5).contains(frame),
                    "\(what): \(Swift.type(of: c)) \(c.accessibilityIdentifier()) \(frame) is cut by \(Swift.type(of: v)) \(visible)"
                )
                view = v.superview
            }
        }
        for (i, a) in controls.enumerated() {
            for b in controls[(i + 1)...] where a.superview === b.superview {
                let fa = a.frame.insetBy(dx: 1, dy: 1)
                XCTAssertFalse(
                    fa.intersects(b.frame.insetBy(dx: 1, dy: 1)),
                    "\(what): \(a.accessibilityIdentifier()) overlaps \(b.accessibilityIdentifier())")
            }
        }
    }
}
