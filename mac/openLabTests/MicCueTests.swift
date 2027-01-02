// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// The pieces under the Mic cue's I/O tab: which channel counts and first inputs it offers, the
/// devices a new patch can be made on, and how a patch's device is named.
final class MicIOSpecTests: XCTestCase {
    func testTheChannelMenusLeaveRoomAndStopAtTheDeviceAndAtTwentyFour() {
        XCTAssertEqual(MicIOControls.channelCounts(deviceInputs: 8, current: 1), Array(1...8))
        XCTAssertEqual(MicIOControls.channelCounts(deviceInputs: 30, current: 1), Array(1...24), "never above 24")
        XCTAssertEqual(MicIOControls.channelCounts(deviceInputs: nil, current: 1), Array(1...24))
        XCTAssertEqual(MicIOControls.channelCounts(deviceInputs: 1, current: 2), [1, 2], "the cue's own is kept")
        XCTAssertEqual(MicIOControls.firstInputs(deviceInputs: 8, channels: 3, current: 1), Array(1...6))
        XCTAssertEqual(MicIOControls.firstInputs(deviceInputs: 2, channels: 2, current: 1), [1])
        XCTAssertEqual(MicIOControls.firstInputs(deviceInputs: nil, channels: 1, current: 1), Array(1...64))
        XCTAssertEqual(MicIOControls.firstInputs(deviceInputs: 2, channels: 2, current: 3), [1, 3])
    }

    func testADeviceWithNoInputsIsNotOfferedAndAPatchNamesItsDevice() throws {
        let devices = try JSONDecoder().decode(
            [InputDeviceEntry].self,
            from: Data(
                #"[{"name":"Desk","channels":2,"is_default":true},{"name":"Out only","channels":0}]"#.utf8))
        XCTAssertEqual(InputPatchDevice.offered(devices), [.system, .named("Desk")])
        XCTAssertEqual(
            InputPatchDevice.system.title(devices: devices), String(format: loc("inputs.device.systemNow"), "Desk"))
        XCTAssertEqual(
            InputPatchDevice.named("Gone").title(devices: devices),
            String(format: loc("inputs.device.notConnected"), "Gone"))
        XCTAssertEqual(InputPatchDevice.named("Gone").title(devices: nil), "Gone", "not judged before the list")
        XCTAssertEqual(InputPatchDevice.named("Desk").newPatchName(among: ["Desk"]), "Desk 2")
        for device in [InputPatchDevice.none, .system, .named("Desk")] {
            XCTAssertEqual(InputPatchDevice(device.json), device)
        }
    }
}

/// The Mic cue flows (CT-02, AUD-20; QLab 5 manual pp. 105-108, 186-188) against the real engine,
/// whose audio inputs are virtual: a test plugs one, and while a Mic cue reads it it carries a
/// steady -12 dBFS (0.25) on every input.
@MainActor
final class MicCueTests: XCTestCase {
    var app: AppController!
    var engine: TestEngine!
    var doc: ModelID = "none"
    var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    var store: WorkspaceStore { wc.store }
    var io: MicIOControls { wc.inspector.micIO }

    override func setUp() async throws {
        engine = try await TestEngine.start()
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) })
        app = AppController(session: session, scheduler: ManualScheduler())
        app.keyWindow = { [unowned self] in app.windows[doc]?.window }
        app.isTextEditing = { false }
        app.beep = {}
        session.start()
        await assertEventually { session.appClient.state == .connected }
    }

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        engine?.stopInBackground()
    }

    // MARK: Doing what the operator and the devices do

    func newWorkspace() async throws {
        guard case .success(let made) = await app.session.newWorkspace() else { return XCTFail("new") }
        doc = made
        try await windowUp()
    }

    private func windowUp() async throws {
        await assertEventually("the window shows the workspace") {
            self.app.windows[self.doc]?.store.model != nil && self.app.windows[self.doc]?.cueList.listID != nil
        }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1300, height: 860), display: false)
        wc.window?.layoutIfNeeded()
    }

    func sync() async { _ = await store.client.send({ .request(id: $0, .listPatchMappings) }) }

    func play(_ seconds: Double) async throws {
        try await engine.advance(seconds: seconds)
        await sync()
    }

    func soon(
        _ message: String = "never became true", line: UInt = #line, advancing seconds: Double = 0,
        _ condition: @MainActor () async -> Bool
    ) async {
        let ok = await eventually {
            try? await self.play(seconds)
            return await condition()
        }
        XCTAssertTrue(ok, message, line: line)
    }

    /// A virtual input device is plugged in with `channels` inputs; the app has heard of it once a
    /// workspace is open.
    func plug(_ name: String, channels: Int) async {
        guard case .success = await engine.request(.inputPlug(name: name, channels: channels)) else {
            return XCTFail("plug \(name)")
        }
        guard app.windows[doc] != nil else { return }
        await soon("the app lists \(name)") {
            await self.store.refreshInputDevices()
            return self.store.inputDevices?.devices.contains { $0.name == name } == true
        }
    }

    func unplug(_ name: String) async {
        guard case .success = await engine.request(.inputUnplug(name: name)) else { return XCTFail("unplug") }
        await soon("the app no longer lists \(name)") {
            self.store.inputDevices?.devices.contains { $0.name == name } == false
        }
    }

    func access(_ access: MicrophoneAccess) async {
        guard case .success = await engine.request(.inputAccess(access)) else { return XCTFail("access") }
        await soon("the app knows the access") { self.store.inputDevices?.access == access }
    }

    func go() async throws {
        wc.masthead.goButton.performClick(nil)
        await sync()
        try await play(0)
    }

    func choose(_ popup: NSPopUpButton, _ title: String, line: UInt = #line) {
        let i = popup.indexOfItem(withTitle: title)
        XCTAssertGreaterThanOrEqual(i, 0, "\(title) in \(popup.itemTitles)", line: line)
        popup.selectItem(at: i)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target), line: line)
    }

    /// Chooses `title` in the submenu of the input pop-up's new-patch item.
    func chooseNewPatch(on title: String, line: UInt = #line) throws {
        let item = try XCTUnwrap(
            io.inputPopup.menu?.items.first { $0.title == loc("inspector.io.mic.newPatch") }, line: line)
        let sub = try XCTUnwrap(item.submenu, line: line)
        let i = sub.indexOfItem(withTitle: title)
        XCTAssertGreaterThanOrEqual(i, 0, "\(title) in \(sub.items.map(\.title))", line: line)
        sub.performActionForItem(at: i)
    }

    func type(_ text: String, in field: NSTextField) throws {
        let window = try XCTUnwrap(field.window)
        if field.currentEditor() == nil { XCTAssertTrue(window.makeFirstResponder(field), "the field takes the focus") }
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView, "typing in a field")
        editor.selectAll(nil)
        editor.deleteBackward(nil)
        if !text.isEmpty { editor.insertText(text, replacementRange: editor.selectedRange()) }
        let enter = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36))
        editor.keyDown(with: enter)
        window.makeFirstResponder(nil)
    }

    func settings(_ page: SettingsPage) async -> WorkspaceSettingsWindowController {
        await wc.showSettings(page: page).value
        let sc = wc.settingsWindow
        addTeardownBlock { @MainActor in sc.close() }
        sc.window?.layoutIfNeeded()
        return sc
    }

    func add(_ kind: NewCueKind) async throws -> ModelID {
        let made = await wc.editor.add(kind)
        let id = try XCTUnwrap(made)
        await soon("the new cue is shown") { self.wc.inspector.cue?.id == id }
        return id
    }

    func show(_ id: ModelID, tab: String) async {
        wc.cueList.selectAsUser([id])
        await soon("the inspector shows the cue") { self.wc.inspector.cue?.id == id }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: tab)
        wc.window?.layoutIfNeeded()
    }

    /// A workspace whose one input patch reads `device` (the engine makes one per input device it
    /// lists), and a Mic cue on it and on the first output patch, shown on its I/O tab.
    func micOn(_ device: String = "Desk", channels: Int = 2) async throws -> ModelID {
        await plug(device, channels: channels)
        try await newWorkspace()
        await soon("the inputs are listed") {
            await self.store.refreshInputDevices()
            return self.store.inputDevices?.devices.isEmpty == false
        }
        let id = try await add(.mic)
        await show(id, tab: "io")
        await soon("a playable cue") {
            self.status(id) != loc("cue.state.broken") && self.kind(id)?["input_patch"] != .null
        }
        return id
    }

    func kind(_ id: ModelID) -> JSONValue? { store.model?.cue(id)?.raw["kind"] }

    func cueCell(_ id: ModelID, _ column: String) -> CueCell? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        guard row >= 0, col >= 0 else { return nil }
        return ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell
    }

    func status(_ id: ModelID) -> String? {
        guard let cell = cueCell(id, "status"), !cell.images[1].isHidden else { return nil }
        return cell.images[1].accessibilityLabel()
    }

    func brokenTip(_ id: ModelID) -> String? {
        guard status(id) == loc("cue.state.broken") else { return nil }
        return cueCell(id, "status")?.images[1].toolTip
    }

    func running(_ id: ModelID) -> Bool { store.cueStates[id]?.state == .running }

    /// The Warnings list's words, every row's title and detail.
    var warnings: [String] { WarningRows.make(store: store).map { "\($0.title) \($0.detail)" } }

    /// The cue shown on its Levels tab with the tab's meter on screen (a meter counts only then).
    func showMeters(_ id: ModelID) async {
        await show(id, tab: "levels")
        wc.window?.orderFront(nil)
        wc.inspector.audioLevels.meter.updateLive()
        XCTAssertGreaterThan(store.meters.visibleCount, 0, "the Levels tab's meter is on screen")
    }

    /// The loudest the cue's meter reads on `channel` over three tenths of a second, after a tenth
    /// to let an edit reach the sound.
    func metered(_ id: ModelID, channel: Int) async throws -> Float {
        try await play(0.1)
        store.meters.reset()
        var peak: Float = 0
        for _ in 0..<3 {
            try await play(0.1)
            store.meters.tick(0)
            peak = max(peak, store.meters.level(.cue(id), channel: channel))
        }
        return peak
    }

    // MARK: Flows

    /// Add a Mic cue: the Cues menu's item (Command-2) and the toolbar's button beside Audio add one
    /// after the selection, selected, with the mic drawing, named as the kind, broken with no input
    /// patch, its Duration editable and its Target not applicable.
    func testAddAMicCue() async throws {
        try await newWorkspace()
        XCTAssertTrue(store.model?.inputPatches.isEmpty == true, "no input device: no input patch")
        let delegate = AppDelegate()
        delegate.appController = app
        let menus = MainMenu.make()
        delegate.menuNeedsUpdate(menus.cues)
        let item = try XCTUnwrap(menus.cues.items.first { $0.representedObject as? String == "mic" })
        XCTAssertEqual(item.keyEquivalent, "2")
        XCTAssertEqual(item.title, String(format: loc("menu.cues.new"), loc("cue.type.mic")))
        delegate.newCue(item)
        await soon("a Mic cue is added and selected") {
            self.wc.cueList.roots.map(\.cue.kindType) == ["mic"]
                && self.wc.cueList.selectedIDs() == [self.wc.cueList.roots[0].id]
        }
        let id = wc.cueList.roots[0].id
        let icon = try XCTUnwrap(cueCell(id, "status")).images[4]
        XCTAssertEqual(Icon.drawing(shownBy: icon.image), .kindMic)
        XCTAssertEqual(icon.accessibilityLabel(), loc("cue.type.mic"))
        // Untitled as other kinds with no default name: an empty Name cell, the kind as the inspector's
        // name placeholder.
        XCTAssertEqual(cueCell(id, "name")?.label.stringValue, "", "an untitled Mic cue")
        await soon("broken with no input patch") {
            self.brokenTip(id)?.contains(ProblemText.text(for: "problem.no_input_patch") ?? "-") == true
        }
        await show(id, tab: "basics")
        XCTAssertEqual(wc.inspector.nameField.placeholderString, loc("cue.type.mic"))
        XCTAssertTrue(wc.inspector.durationField.isEnabled, "Duration is typed")
        XCTAssertEqual(wc.inspector.durationField.stringValue, CueTime.precise(0))
        XCTAssertTrue(wc.inspector.targetField.isHidden)
        XCTAssertEqual(wc.inspector.targetNote.stringValue, loc("inspector.target.notApplicable"))
        XCTAssertEqual(
            wc.inspector.tabView.tabViewItems.compactMap { $0.identifier as? String },
            ["basics", "triggers", "io", "levels", "trim", "audioFx"])
        // The toolbar's button beside Audio adds another after it.
        let group = try XCTUnwrap(CueToolbarView.kinds.firstIndex { $0.contains(.mic) })
        XCTAssertEqual(CueToolbarView.kinds[group], [.audio, .mic])
        wc.cueToolbar.add(group: group, segment: 1)
        await soon("a second Mic cue after the first") {
            self.wc.cueList.roots.map(\.cue.kindType) == ["mic", "mic"]
                && self.wc.cueList.selectedIDs() == [self.wc.cueList.roots[1].id]
        }
    }

    /// Set the input and output on the I/O tab: the input pop-up lists the patch with its device, the
    /// channel menu stops at the device's inputs and at 24, the first input leaves room, the output
    /// format line says the device's channels and rate, and the row loses its broken mark once both
    /// patches are chosen. Edit opens the Audio Inputs page; the output's Edit its patch.
    func testSetTheInputAndOutputOnTheIOTab() async throws {
        let id = try await micOn("Desk", channels: 8)
        let patch = try XCTUnwrap(store.model?.inputPatches.first)
        XCTAssertEqual(patch.raw["name"]?.stringValue, "Desk", "the workspace's patch on the device")
        choose(io.inputPopup, loc("inspector.io.patchNone"))
        await soon("broken with no input patch") { self.brokenTip(id) != nil }
        XCTAssertFalse(io.problemLabel.isHidden, "the inspector says why")
        XCTAssertEqual(io.problemLabel.stringValue, ProblemText.text(for: "problem.no_input_patch"))
        choose(io.inputPopup, String(format: loc("inspector.io.mic.patchItem"), "Desk", "Desk"))
        await soon("playable again") { self.brokenTip(id) == nil && self.kind(id)?["input_patch"] != .null }
        XCTAssertTrue(io.problemLabel.isHidden)
        XCTAssertEqual(io.channelsPopup.itemTitles, (1...8).map(String.init), "up to the device's inputs")
        XCTAssertEqual(io.deviceLabel.stringValue, String(format: loc("inspector.io.mic.ofMany"), 8))
        choose(io.channelsPopup, "3")
        await soon("three channels") { self.kind(id)?["channels"] == .int(3) }
        XCTAssertEqual(io.firstPopup.itemTitles, (1...6).map(String.init), "only inputs that leave room")
        choose(io.firstPopup, "6")
        await soon("from input 6") { self.kind(id)?["first_channel"] == .int(6) }
        // More channels than leave room after it: the first input moves down so they fit.
        choose(io.channelsPopup, "4")
        await soon("four from input 5") {
            self.kind(id)?["channels"] == .int(4) && self.kind(id)?["first_channel"] == .int(5)
        }
        XCTAssertEqual(wc.inspector.audioLevels.matrix.inputs, 4, "an input row per channel")
        // The output: the workspace's patch, with its device's format; none breaks the cue.
        // The output patch's device and its outputs (its rate joins once the engine reports it).
        await soon("the output format line") {
            self.wc.inspector.videoIO.outputFormatLabel.stringValue.hasPrefix(
                String(format: loc("inspector.io.outputs.many"), 2))
        }
        choose(wc.inspector.outputPatchPopup, loc("inspector.io.patchNone"))
        await soon("broken with no output patch") { self.brokenTip(id) != nil }
        choose(wc.inspector.outputPatchPopup, try XCTUnwrap(wc.inspector.outputPatchNames.first))
        await soon("playable") { self.brokenTip(id) == nil }
        // A device with more inputs than a Mic cue takes: the menu stops at 24.
        await plug("Big", channels: 30)
        let sc = await settings(.audioInputs)
        choose(sc.inputsPane.devicePopups[0], String(format: loc("settings.inputs.deviceMany"), "Big", 30))
        await soon("the patch reads Big") {
            InputPatchDevice(self.store.model?.inputPatches.first?.raw["device"]) == .named("Big")
        }
        sc.close()
        await show(id, tab: "io")
        await soon("24 at most") { self.io.channelsPopup.itemTitles == (1...24).map(String.init) }
        // The Edit buttons open the settings that go with them.
        io.editButton.performClick(nil)
        await soon("Audio Inputs") { self.wc.settingsWindow.shownPage == .audioInputs }
        wc.settingsWindow.close()
        let reading = kind(id)?["input_patch"]
        choose(io.inputPopup, loc("inspector.io.mic.settings"))
        await soon("Audio Inputs from the pop-up") { self.wc.settingsWindow.shownPage == .audioInputs }
        XCTAssertEqual(kind(id)?["input_patch"], reading, "the cue keeps its patch")
        XCTAssertEqual(
            io.inputPopup.titleOfSelectedItem, String(format: loc("inspector.io.mic.patchItem"), "Desk", "Big"))
        wc.settingsWindow.close()
        wc.inspector.editPatchButton.performClick(nil)
        await soon("the output patch's editor") { self.wc.settingsWindow.patchEditor != nil }
        wc.settingsWindow.patchEditor?.close()
    }

    /// Create an input patch from the cue: with no patch, the pop-up's new-patch entry lists this
    /// Mac's inputs; choosing one makes a patch on it that the cue reads, listed on Audio Inputs with
    /// its device and inputs.
    func testCreateAnInputPatchFromTheCue() async throws {
        try await newWorkspace()
        let id = try await add(.mic)
        await show(id, tab: "io")
        await plug("Desk", channels: 2)
        await soon("the device is offered") {
            self.io.inputPopup.menu?.items.first { $0.title == loc("inspector.io.mic.newPatch") }?.submenu?
                .items.contains { $0.title == "Desk" } == true
        }
        try chooseNewPatch(on: "Desk")
        await soon("a patch on Desk that the cue reads") {
            guard let patch = self.store.model?.inputPatches.first else { return false }
            return self.kind(id)?["input_patch"]?.stringValue == patch.id.raw
                && InputPatchDevice(patch.raw["device"]) == .named("Desk")
        }
        await soon("shown chosen") {
            self.io.inputPopup.titleOfSelectedItem == String(format: loc("inspector.io.mic.patchItem"), "Desk", "Desk")
        }
        let undo = await store.undo()
        guard case .success = undo else { return XCTFail("undo") }
        await soon("one undo takes both back") {
            self.store.model?.inputPatches.isEmpty == true && self.kind(id)?["input_patch"] == .null
        }
        let redo = await store.redo()
        guard case .success = redo else { return XCTFail("redo") }
        let sc = await settings(.audioInputs)
        await soon("listed on Audio Inputs") { sc.inputsPane.nameFields.first?.stringValue == "Desk" }
        XCTAssertEqual(
            sc.inputsPane.devicePopups.first?.titleOfSelectedItem,
            String(format: loc("settings.inputs.deviceMany"), "Desk", 2))
    }

    /// Start a Mic cue and hear it: GO plays it with its time counting and no end, Active Cues lists it,
    /// and its Levels meters read the input's level on each channel.
    func testStartAMicCueAndHearIt() async throws {
        let id = try await micOn("Desk", channels: 2)
        choose(io.channelsPopup, "2")
        await soon("two channels") { self.kind(id)?["channels"] == .int(2) }
        try await go()
        await soon("playing") { self.running(id) }
        // GO moved the playhead, and the selection with it, past the one cue.
        await showMeters(id)
        try await play(1)
        await soon("its time counts, with no end") {
            guard let p = self.store.progress[id], p.elapsed >= 0.9, p.remaining == nil else { return false }
            return self.cueCell(id, "duration")?.label.stringValue == CueTime.running(p.elapsed)
        }
        XCTAssertNil(wc.cueList.restingDuration(try XCTUnwrap(wc.cueList.node(id))), "no end")
        XCTAssertTrue(wc.sidebar.activeCues.contains(id))
        let left = try await metered(id, channel: 0)
        let right = try await metered(id, channel: 1)
        XCTAssertEqual(left, 0.25, accuracy: 0.02, "the input's level comes through")
        XCTAssertEqual(right, 0.25, accuracy: 0.02, "on the second channel's routed output too")
    }

    /// Stop, panic and a set duration: Stop and Panic end it and the row goes back to idle; with 5 s
    /// typed it ends itself at 5 s; a Fade cue may take it as its target and fades it.
    /// A microphone has no length: its Active Cues row shows no line, and a press on it tells nothing.
    func testFlow9AMicrophonesRowHasNoLineAndAPressSendsNothing() async throws {
        let id = try await micOn()
        var told: [TransportAction] = []
        wc.onCueAction = { told.append($0) }
        try await go()
        try await play(1)
        await soon("the mic has a row") { self.wc.sidebar.activeCues.contains(id) }
        let cell = try wc.activeRow(id)
        cell.mouseMoved(with: try cell.mouse(.mouseMoved, at: 0.5))
        XCTAssertTrue(cell.line.isHidden)
        try cell.click(at: 0.75)
        XCTAssertNil(wc.sidebar.scrubHold)
        XCTAssertEqual(told, [])
    }

    func testStopPanicAndASetDuration() async throws {
        let id = try await micOn()
        try await go()
        await soon("playing") { self.running(id) }
        wc.cueList.selectAsUser([id])
        await app.perform(.stopSelected).value
        try await play(1)
        await soon("stopped") { !self.running(id) && self.status(id) == nil }
        wc.cueList.selectAsUser([id])
        try await go()
        await soon("playing again") { self.running(id) }
        await app.perform(.panic).value
        try await play(2)
        await soon("panicked") { !self.running(id) && self.status(id) == nil }
        await show(id, tab: "basics")
        try type("5", in: wc.inspector.durationField)
        await soon("five seconds") { self.kind(id)?["duration"]?.doubleValue == 5 }
        XCTAssertEqual(cueCell(id, "duration")?.label.stringValue, CueTime.running(5))
        wc.cueList.selectAsUser([id])
        try await go()
        await soon("playing") { self.running(id) }
        try await play(4.5)
        XCTAssertTrue(running(id), "not yet")
        try await play(1)
        await soon("it ended at five seconds") { !self.running(id) }
        // A Fade cue aimed at it.
        wc.cueList.selectAsUser([id])
        let fade = try await add(.fade)
        await soon("the Fade targets the Mic cue") {
            self.store.model?.cue(fade)?.raw["kind"]?["target"]?.stringValue == id.raw
        }
        // Its main level ticked to fade, and the target stopped when done, as for an Audio cue.
        let levels = JSONValue.object(["master_db": .double(-20), "output_db": .array([]), "crosspoints": .array([])])
        let fadeFields = Command.setProperty(
            fade, .kindFields(["levels": levels, "stop_target_when_done": .bool(true)]))
        guard case .success = await store.send(command: fadeFields) else { return XCTFail("the Fade's levels") }
        await soon("the Fade is playable") { self.brokenTip(fade) == nil }
        wc.cueList.selectAsUser([id])
        try await go()
        await soon("the Mic cue plays") { self.running(id) }
        wc.cueList.selectAsUser([fade])
        try await go()
        try await play(3.5)
        await soon("the Fade faded it and stopped it, before its own five seconds") { !self.running(id) }
    }

    /// Levels, trims and routing while playing: the tabs are the Audio cue's, an input row per
    /// channel, and a crosspoint, an input level and a trim typed in their boxes reach the sound at
    /// once, each on the output it feeds.
    func testLevelsTrimsAndRoutingWhilePlaying() async throws {
        let id = try await micOn("Desk", channels: 2)
        choose(io.channelsPopup, "2")
        await soon("two channels, the second routed to output 2") {
            let crosspoints = self.kind(id)?["levels"]?["crosspoints"]?.arrayValue ?? []
            return self.kind(id)?["channels"] == .int(2)
                && crosspoints.contains { $0["input"] == .int(1) && $0["output"] == .int(1) }
        }
        await show(id, tab: "levels")
        let levels = wc.inspector.audioLevels
        XCTAssertEqual(levels.matrix.inputs, 2)
        try await go()
        await soon("playing") { self.running(id) }
        await showMeters(id)
        let first = try await metered(id, channel: 0)
        XCTAssertEqual(first, 0.25, accuracy: 0.02)
        // Channel 1's crosspoint to output 1, 6 dB down: output 1 at half, output 2 as it was.
        try typeInBox(levels, .cross(input: 0, output: 0), "-6")
        await soon("the crosspoint is stored") {
            (self.kind(id)?["levels"]?["crosspoints"]?.arrayValue ?? []).contains {
                $0["input"] == .int(0) && $0["output"] == .int(0) && $0["db"]?.doubleValue == -6
            }
        }
        let routed = try await metered(id, channel: 0)
        XCTAssertEqual(routed, 0.125, accuracy: 0.01, "heard at once")
        let other = try await metered(id, channel: 1)
        XCTAssertEqual(other, 0.25, accuracy: 0.02, "output 2 as it was")
        // Channel 2's input level, 6 dB down: output 2 at half.
        try typeInBox(levels, .input(1), "-6")
        await soon("the input level is stored") {
            self.kind(id)?["levels"]?["input_db"]?.arrayValue?.dropFirst().first?.doubleValue == -6
        }
        let input = try await metered(id, channel: 1)
        XCTAssertEqual(input, 0.125, accuracy: 0.01, "heard at once")
        // Output 1's trim on the Trim tab, which has the Levels tab's outputs, 6 dB down: output 1
        // at a quarter.
        await show(id, tab: "trim")
        let trims = wc.inspector.trimLevels
        XCTAssertEqual(trims.matrix.outputNames.count, levels.matrix.outputNames.count)
        try typeInBox(trims, .output(0), "-6")
        await soon("the trim is stored") {
            self.kind(id)?["levels"]?["output_trim_db"]?.arrayValue?.first?.doubleValue == -6
        }
        await showMeters(id)
        let trimmed = try await metered(id, channel: 0)
        XCTAssertEqual(trimmed, 0.0625, accuracy: 0.008, "heard at once")
        XCTAssertTrue(running(id), "still playing")
    }

    /// Types `text` in the box of `slot` as the operator does: a double-click where the box is
    /// drawn opens it for typing, then the text and Return.
    func typeInBox(_ panel: LevelsPanel, _ slot: LevelSet.Slot, _ text: String, line: UInt = #line) throws {
        let window = try XCTUnwrap(panel.matrix.window, line: line)
        window.layoutIfNeeded()
        panel.board.scrollToVisible(panel.board.convert(panel.matrix.rect(of: slot), from: panel.matrix))
        let box = panel.matrix.rect(of: slot)
        let at = panel.matrix.convert(NSPoint(x: box.midX, y: box.midY), to: nil)
        let under = window.contentView?.hitTest(window.contentView?.superview?.convert(at, from: nil) ?? at)
        XCTAssertTrue(
            under === panel.matrix, "the box is under the pointer, not \(String(describing: under))", line: line)
        let doubleClick = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: at, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 2, pressure: 1))
        panel.matrix.mouseDown(with: doubleClick)
        XCTAssertFalse(panel.levelField.isHidden, "the box opens for typing", line: line)
        try type(text, in: panel.levelField)
        XCTAssertTrue(panel.levelField.isHidden, "Return closes the box", line: line)
    }

    /// Broken reasons: no input patch, no output patch, more channels than the device has, the device
    /// gone; each has its own words in the row's tooltip, the inspector and the Warnings list, and
    /// clears when put right.
    func testBrokenReasons() async throws {
        let id = try await micOn("Desk", channels: 1)
        var seen: [String] = []
        func broken(_ what: String, line: UInt = #line) async {
            await soon("broken: \(what)", line: line, advancing: 0.25) { self.brokenTip(id) != nil }
            let tip = brokenTip(id) ?? ""
            XCTAssertFalse(seen.contains(tip), "\(what) has words of its own: \(tip)", line: line)
            seen.append(tip)
            await show(id, tab: "io")
            XCTAssertFalse(io.problemLabel.isHidden, what, line: line)
            XCTAssertTrue(tip.contains(io.problemLabel.stringValue), "\(what): the inspector says it too", line: line)
            XCTAssertTrue(
                warnings.contains { $0.contains(io.problemLabel.stringValue) }, "\(what) in \(warnings)", line: line)
        }
        choose(io.inputPopup, loc("inspector.io.patchNone"))
        await broken("no input patch")
        choose(io.inputPopup, String(format: loc("inspector.io.mic.patchItem"), "Desk", "Desk"))
        choose(wc.inspector.outputPatchPopup, loc("inspector.io.patchNone"))
        await broken("no output patch")
        choose(wc.inspector.outputPatchPopup, try XCTUnwrap(wc.inspector.outputPatchNames.first))
        await soon("playable") { self.brokenTip(id) == nil }
        // Two channels on the one-input device: only settable from elsewhere (the menu stops at 1).
        XCTAssertEqual(io.channelsPopup.itemTitles, ["1"])
        guard case .success = await store.send(command: .setProperty(id, .kindFields(["channels": .int(2)]))) else {
            return XCTFail("two channels")
        }
        await broken("two channels on a one-input device")
        XCTAssertEqual(io.channelsPopup.titleOfSelectedItem, "2", "the cue's own count is shown")
        choose(io.channelsPopup, "1")
        await soon("playable") { self.brokenTip(id) == nil }
        await unplug("Desk")
        await broken("the device gone")
        XCTAssertTrue(seen.last?.contains("Desk") == true, "names the device")
        await plug("Desk", channels: 1)
        await soon("playable once it is back", advancing: 0.5) { self.brokenTip(id) == nil }
    }

    /// A Mic cue with no output patch says so without a word of a file: it has none.
    func testNoOutputPatchReasonIsTheMicCuesOwn() async throws {
        let id = try await micOn("Desk", channels: 1)
        await show(id, tab: "io")
        choose(wc.inspector.outputPatchPopup, loc("inspector.io.patchNone"))
        await soon("broken with no output patch", advancing: 0.25) { self.brokenTip(id) != nil }
        let words = io.problemLabel.stringValue
        XCTAssertTrue(words.hasPrefix("No output patch is chosen"), words)
        XCTAssertFalse(words.lowercased().contains("file"), words)
        XCTAssertTrue(brokenTip(id)?.contains(words) == true, "the tooltip says it")
        XCTAssertTrue(warnings.contains { $0.contains(words) }, "Warnings says it: \(warnings)")
    }

    /// The reason for an input device that is not connected says GO plays the cue once it is, as
    /// the paused cue's tooltip does: nothing restarts by itself.
    func testGoneInputDeviceReasonSaysGoPlaysIt() async throws {
        let id = try await micOn("Desk", channels: 1)
        await unplug("Desk")
        await soon("broken with the device gone", advancing: 0.25) { self.brokenTip(id) != nil }
        await show(id, tab: "io")
        let words = io.problemLabel.stringValue
        XCTAssertTrue(words.contains("GO plays the cue"), words)
        XCTAssertFalse(words.contains("plays again"), words)
        XCTAssertTrue(brokenTip(id)?.contains(words) == true, "the tooltip says it")
        XCTAssertTrue(warnings.contains { $0.contains(words) }, "Warnings says it: \(warnings)")
    }

    /// Unplugged input device: the playing cue stops and shows paused by the loss, other cues play on,
    /// Warnings names the input; plugged back, nothing starts by itself and GO plays it again.
    func testUnpluggedInputDevice() async throws {
        let id = try await micOn()
        let wait = try await add(.wait)
        await show(wait, tab: "basics")
        try type("60", in: wc.inspector.durationField)
        wc.cueList.selectAsUser([id])
        try await go()
        try await go()  // the playhead moved on to the Wait cue
        await soon("both playing") { self.running(id) && self.running(wait) }
        await unplug("Desk")
        try await play(0.5)
        await soon("paused by the loss", advancing: 0.25) {
            self.store.cueStates[id]?.state == .paused && self.store.cueStates[id]?.reason == .deviceLost
        }
        XCTAssertTrue(running(wait), "the other cue plays on")
        XCTAssertEqual(status(id), loc("cue.state.paused"))
        await soon("Warnings names the input") { self.warnings.contains { $0.contains("Desk") } }
        await plug("Desk", channels: 2)
        try await play(1)
        await soon("playable again", advancing: 0.5) { self.store.problems[id]?.isEmpty != false }
        XCTAssertFalse(running(id), "nothing starts by itself")
        wc.cueList.selectAsUser([id])
        try await go()
        await soon("GO plays it again") { self.running(id) }
    }

    /// Microphone permission (macOS): denied access breaks the cue with its own words saying where to
    /// allow it, Warnings says so, Audio Inputs shows it with a button to the privacy settings; once
    /// allowed the cue plays with no restart.
    func testMicrophonePermission() async throws {
        // Refused before a Mic cue opened the input (the system asks once, at that first open).
        await plug("Desk", channels: 2)
        try await newWorkspace()
        await access(.denied)
        let id = try await add(.mic)
        let other = try await add(.wait)
        await soon("broken for the access", advancing: 0.5) {
            self.brokenTip(id)?.contains(loc("problem.input_unavailable.permission_denied")) == true
        }
        XCTAssertNil(brokenTip(other), "only the Mic cue is affected")
        await soon("Warnings says where to allow it") {
            self.warnings.contains { $0.contains(loc("warnings.device.microphone_denied")) }
        }
        let sc = await settings(.audioInputs)
        await soon("the page says so") { !sc.inputsPane.accessLabel.isHidden && !sc.inputsPane.privacyButton.isHidden }
        var opened: URL?
        sc.inputsPane.openURL = { opened = $0 }
        sc.inputsPane.privacyButton.performClick(nil)
        XCTAssertEqual(opened, AudioInputsPane.privacySettings)
        await access(.granted)
        await soon("playable with no restart", advancing: 0.5) { self.brokenTip(id) == nil }
        await soon("the page's line goes") { sc.inputsPane.privacyButton.isHidden }
        wc.cueList.selectAsUser([id])
        try await go()
        await soon("it plays") { self.running(id) }
    }

    /// Show Mode, narrow window: GO plays a Mic cue, the I/O tab is locked, and at the least window its
    /// pop-ups lie inside the tab and do not overlap.
    func testShowModeNarrowWindowOverrides() async throws {
        let id = try await micOn()
        wc.setShowMode(true)
        await soon("Show Mode") { self.wc.isShowMode && self.store.showMode }
        await show(id, tab: "io")
        XCTAssertFalse(io.inputPopup.isEnabled)
        XCTAssertFalse(io.channelsPopup.isEnabled)
        XCTAssertFalse(wc.inspector.outputPatchPopup.isEnabled)
        wc.cueList.selectAsUser([id])
        try await go()
        await soon("GO plays it") { self.running(id) }
        await app.perform(.stopAll).value
        wc.setShowMode(false)
        await soon("Edit Mode") { !self.store.showMode }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 800, height: 500), display: true)
        await show(id, tab: "io")
        wc.window?.layoutIfNeeded()
        let tab = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
        let controls: [NSView] = [
            io.inputPopup, io.editButton, io.channelsPopup, io.firstPopup, wc.inspector.outputPatchPopup,
            wc.inspector.editPatchButton,
        ]
        let frames = controls.map { $0.convert($0.bounds, to: tab) }
        for (c, f) in zip(controls, frames) {
            XCTAssertTrue(tab.bounds.insetBy(dx: -0.5, dy: -0.5).contains(f), "\(c.accessibilityIdentifier()) \(f)")
            XCTAssertGreaterThanOrEqual(f.width, c.fittingSize.width - 1, "\(c.accessibilityIdentifier()) not cut")
        }
        for i in frames.indices {
            for j in frames.indices where j > i {
                XCTAssertFalse(frames[i].insetBy(dx: 1, dy: 1).intersects(frames[j]), "\(i) and \(j) overlap")
            }
        }
    }

    /// A Mic cue in Show Mode starts by its hotkey, and by a Start cue that GO fires.
    func testAMicCueStartsByItsHotkeyAndByAStartCueInShowMode() async throws {
        let id = try await micOn()
        guard
            case .success = await store.send(
                command: .setProperty(id, .triggers(hotkey: KeyChord("k").hotkeyJSON, enabled: true)))
        else { return XCTFail("hotkey") }
        let start = try await add(.start)
        guard case .success = await store.send(command: .setProperty(start, .target(id))) else {
            return XCTFail("target")
        }
        wc.setShowMode(true)
        await soon("Show Mode") { self.wc.isShowMode && self.store.showMode }
        wc.window?.makeFirstResponder(wc.cueList.outlineView)
        let key = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: "k", charactersIgnoringModifiers: "k", isARepeat: false, keyCode: 40))
        XCTAssertNil(app.handleKeyDown(key), "the hotkey is taken")
        app.handleKeyUp(key)
        await soon("the hotkey starts it") { self.running(id) }
        await app.perform(.stopAll).value
        await soon("stopped", advancing: 0.5) { !self.running(id) }
        wc.cueList.selectAsUser([start])
        await sync()
        try await go()
        await soon("the Start cue starts it") { self.running(id) }
    }

    /// At the least window the Levels tab's second input row is drawn whole, not cut off under the
    /// tab's edge: the faders give up height before the boxes lose theirs.
    func testLevelsTabAtTheLeastWindowShowsBothInputRows() async throws {
        let id = try await micOn("Desk", channels: 2)
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 800, height: 500), display: true)
        await show(id, tab: "levels")
        wc.window?.layoutIfNeeded()
        let panel = wc.inspector.audioLevels
        let matrix = panel.matrix
        let last = matrix.frame  // the boxes, rows and all, are the matrix
        XCTAssertTrue(
            panel.scroll.documentVisibleRect.insetBy(dx: -0.5, dy: -0.5).contains(last),
            "the boxes \(last) are cut off in \(panel.scroll.documentVisibleRect)")
    }

    /// A Mic cue of six, then eight, inputs at the least window: every fader keeps its least height,
    /// so it can still be dragged, and the board scrolls a wheel's step at a time until each input
    /// row has been shown whole, the last at the foot.
    func testATallLevelsBoardScrollsToItsLastRowAtTheLeastWindow() async throws {
        let id = try await micOn("Desk", channels: 8)
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 800, height: 500), display: true)
        for n in [6, 8] {
            await show(id, tab: "io")
            choose(io.channelsPopup, "\(n)")
            await soon("\(n) channels") { self.kind(id)?["channels"] == .int(Int64(n)) }
            await show(id, tab: "levels")
            wc.window?.layoutIfNeeded()
            let p = wc.inspector.audioLevels
            XCTAssertEqual(p.matrix.inputs, n)
            XCTAssertFalse(p.faders.isEmpty)
            for f in p.faders {
                XCTAssertGreaterThanOrEqual(f.frame.height, LevelsPanel.minFaderHeight, "\(n) inputs: a fader to drag")
            }
            let clip = p.scroll.contentView
            XCTAssertGreaterThan(p.board.frame.height, clip.bounds.height, "\(n) inputs: taller than the tab")
            XCTAssertEqual(p.scroll.verticalScroller?.isHidden, false, "\(n) inputs: a scroller")
            XCTAssertEqual(p.scroll.verticalScroller?.isEnabled, true, "\(n) inputs: a scroller")
            // From the top, as a wheel moves the clip view, a step at a time.
            p.scroll.scroll(clip, to: .zero)
            var whole = Set<Int>()
            for _ in 0..<200 {
                let shown = p.scroll.documentVisibleRect.insetBy(dx: -0.5, dy: -0.5)
                for i in 0..<n where shown.contains(p.board.convert(p.matrix.rect(of: .input(i)), from: p.matrix)) {
                    whole.insert(i)
                }
                let before = clip.bounds.origin
                let next = clip.constrainBoundsRect(
                    NSRect(origin: NSPoint(x: before.x, y: before.y + 10), size: clip.bounds.size))
                if next.origin == before { break }
                p.scroll.scroll(clip, to: next.origin)
                p.scroll.reflectScrolledClipView(clip)
            }
            XCTAssertEqual(whole, Set(0..<n), "\(n) inputs: every row shown whole")
            let last = p.board.convert(p.matrix.rect(of: .input(n - 1)), from: p.matrix)
            XCTAssertTrue(
                p.scroll.documentVisibleRect.insetBy(dx: -0.5, dy: -0.5).contains(last),
                "\(n) inputs: scrolled to the foot, the last row \(last) is in \(p.scroll.documentVisibleRect)")
        }
    }

    /// Save, reopen, copy and paste: the input patch, channels, first input and levels come back from
    /// the file; a pasted copy keeps them; Paste Cue Properties takes an Audio cue's levels and patch
    /// but not its rate.
    func testSaveReopenCopyAndPaste() async throws {
        let id = try await micOn("Desk", channels: 4)
        choose(io.channelsPopup, "2")
        await soon("two") { self.kind(id)?["channels"] == .int(2) }
        choose(io.firstPopup, "3")
        await soon("from 3") { self.kind(id)?["first_channel"] == .int(3) }
        let before = try XCTUnwrap(kind(id))
        let path = engine.folder.appendingPathComponent("mic-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        try await windowUp()
        await soon("the cue is back") { self.kind(id) != nil }
        XCTAssertEqual(kind(id), before, "every field as saved")
        await show(id, tab: "io")
        await soon("the I/O tab shows it") {
            self.io.channelsPopup.titleOfSelectedItem == "2" && self.io.firstPopup.titleOfSelectedItem == "3"
        }
        // Copy and paste.
        let copied = await wc.editor.copySelection(of: [id])
        XCTAssertTrue(copied)
        await wc.editor.paste(after: [id])
        await soon("a pasted copy") { self.wc.cueList.roots.count == 2 }
        let copy = wc.cueList.roots[1].id
        XCTAssertEqual(kind(copy), before, "the copy keeps them")
        // Paste Cue Properties from an Audio cue.
        let audio = try await add(.audio)
        var levels = try XCTUnwrap(kind(audio)?["levels"])
        levels.set("master_db", .double(-9))
        guard case .success = await store.send(command: .setProperty(audio, .kindFields(["levels": levels])))
        else { return XCTFail("the Audio cue's own levels") }
        await soon("-9 dB") { self.kind(audio)?["levels"]?["master_db"]?.doubleValue == -9 }
        let source = try XCTUnwrap(store.model?.cue(audio))
        let mic = try XCTUnwrap(store.model?.cue(id))
        let offered = PasteProperty.offered(from: source, to: [mic], model: store.model).flatMap(\.properties)
        XCTAssertTrue(offered.contains(.levels))
        XCTAssertTrue(offered.contains(.outputPatch))
        XCTAssertFalse(offered.contains(.rate), "a Mic cue has no rate")
        await wc.editor.pasteProperties([.levels], from: source, onto: [id])
        await soon("the Audio cue's levels") {
            self.kind(id)?["levels"]?["master_db"]?.doubleValue == -9
                && self.kind(id)?["channels"] == .int(2)
        }
    }
}
