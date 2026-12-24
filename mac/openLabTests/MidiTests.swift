// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// The logic under the MIDI controls: what a byte field takes, a trigger's and the workspace controls' wire form,
/// and a MIDI cue's settings as read from its kind.
final class MidiSpecTests: XCTestCase {
    func testAByteMatchReadsWhatIsTypedAndWritesTheWireForm() {
        XCTAssertEqual(MidiByteMatch(typed: "60"), .value(60))
        XCTAssertEqual(MidiByteMatch(typed: " >0 "), .above(0))
        XCTAssertEqual(MidiByteMatch(typed: "< 64"), .below(64))
        XCTAssertEqual(MidiByteMatch(typed: ""), .any, "an empty field matches any value")
        XCTAssertEqual(MidiByteMatch(typed: "ANY"), .any)
        for bad in ["128", "-1", ">128", "6 0", "x", "1.5", "0x10", "٣", ">", "1234"] {
            XCTAssertNil(MidiByteMatch(typed: bad), bad)
        }
        XCTAssertNil(MidiByteMatch(wire: ""), "the engine never sends an empty byte")
        XCTAssertEqual(MidiByteMatch.above(0).wire, ">0")
        XCTAssertEqual(MidiByteMatch.any.wire, "any")
        XCTAssertTrue(MidiByteMatch.above(0).matches(1))
        XCTAssertFalse(MidiByteMatch.above(0).matches(0))
        XCTAssertTrue(MidiByteMatch.below(64).matches(63))
        XCTAssertFalse(MidiByteMatch.below(64).matches(64))
    }

    func testATriggerDefaultsAsCoreAndKeepsWhatItReads() throws {
        let none = MidiTriggerSpec(json: nil)
        XCTAssertEqual(none, MidiTriggerSpec())
        XCTAssertEqual(none.command, .noteOn)
        XCTAssertEqual(none.byte1, .value(60))
        XCTAssertEqual(none.byte2, .above(0))
        XCTAssertEqual(none.channel, .workspace)
        let json = try XCTUnwrap(
            JSONValue.parse(
                #"{"enabled":true,"command":"control_change","channel":3,"byte1":"7","byte2":"<100"}"#))
        let spec = MidiTriggerSpec(json: json)
        XCTAssertEqual(spec.channel, .number(3))
        XCTAssertEqual(spec.byte2, .below(100))
        XCTAssertEqual(MidiTriggerSpec(json: spec.json), spec, "it writes what it read")
        XCTAssertEqual(MidiTriggerSpec(json: JSONValue.parse(#"{"channel":"any"}"#)).channel, .any)
        XCTAssertEqual(
            MidiTriggerSpec(json: JSONValue.parse(#"{"channel":17,"command":"pitch_bend"}"#)), MidiTriggerSpec(),
            "out of range values read as the default")
    }

    func testTheWorkspaceControlsRoundTrip() throws {
        var spec = MidiControlsSpec()
        spec.channel = 3
        spec.msc = true
        spec.mscDeviceID = 5
        spec.controls[.go] = MidiControlSpec(command: .noteOn, byte1: .value(60), byte2: .any)
        XCTAssertEqual(MidiControlsSpec(json: spec.json), spec)
        // As the engine's fixture writes it.
        let fixture = try Fixtures.json("client", "command_set_workspace_setting_midi_controls")
        let value = fixture["command"]?["setting"]?["value"]
        let read = MidiControlsSpec(json: value)
        XCTAssertEqual(read.channel, 3)
        XCTAssertEqual(read.controls[.go], MidiControlSpec(command: .noteOn, byte1: .value(60), byte2: .above(0)))
        XCTAssertEqual(read.json, value)
    }

    /// An edit sends the controls whole, so a row the page does not show must be read and sent back.
    func testTheAuditionControlsSurviveAnEditOfAnotherRow() {
        var spec = MidiControlsSpec()
        spec.controls[.auditionGo] = MidiControlSpec(command: .noteOn, byte1: .value(61), byte2: .any)
        spec.controls[.auditionPreview] = MidiControlSpec(command: .noteOn, byte1: .value(62), byte2: .any)
        var edited = MidiControlsSpec(json: spec.json)
        edited.controls[.go] = MidiControlSpec(command: .noteOn, byte1: .value(60), byte2: .any)
        XCTAssertEqual(edited.json["controls"]?.arrayValue?.count, 3)
        XCTAssertEqual(MidiControlsSpec(json: edited.json).controls[.auditionGo], spec.controls[.auditionGo])
    }

    func testAMidiCueReadsItsKindWithCoreDefaults() throws {
        let spec = try XCTUnwrap(MidiCueSpec(kind: JSONValue.parse(#"{"type":"midi","patch":null}"#)))
        XCTAssertEqual(spec.command, .noteOn)
        XCTAssertEqual([spec.channel, spec.byte1, spec.byte2, spec.bend], [1, 60, 64, 8192])
        XCTAssertFalse(spec.fades)
        var fading = spec
        fading.command = .pitchBend
        fading.fade = true
        XCTAssertTrue(fading.fades)
        XCTAssertEqual(fading.fadeMax, 16383)
        XCTAssertNil(MidiCueSpec(kind: JSONValue.parse(#"{"type":"network"}"#)))
        XCTAssertEqual(MidiNumberField.value(" 127 ", in: 0...127), 127)
        XCTAssertNil(MidiNumberField.value("128", in: 0...127))
        XCTAssertNil(MidiNumberField.value("1e2", in: 0...127))
        XCTAssertEqual(MidiSettingsPane.distinct("Desk", among: ["Desk", "Desk 2"]), "Desk 3")
    }
}

/// MIDI in the app (TRG-02, CT-31, PB-10; QLab 5 manual pp. 113-115, 129, 162, 354-356, 373-375), each flow of the
/// MIDI issue on the real engine with its virtual MIDI devices: the operator's action on the window, then what
/// the window shows and what the device got.
@MainActor
final class MidiTests: XCTestCase {
    var app: AppController!
    var engine: TestEngine!
    var doc: ModelID = "none"
    var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    var store: WorkspaceStore { wc.store }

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
        app?.overrides.panel?.close()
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
        _ message: String = "never became true", line: UInt = #line, _ condition: @MainActor () async -> Bool
    ) async {
        let ok = await eventually {
            try? await self.play(0)
            return await condition()
        }
        XCTAssertTrue(ok, message, line: line)
    }

    /// A virtual MIDI device is plugged in, and the workspace has heard of it.
    func plug(_ name: String, output: Bool = true) async {
        guard case .success = await engine.request(.midiPlug(name: name, output: output)) else {
            return XCTFail("plug \(name)")
        }
        await soon("the app lists \(name)") {
            let lists = self.store.midiDevices
            return (output ? lists?.outputs : lists?.inputs)?.contains(name) == true
        }
    }

    func unplug(_ name: String) async {
        guard case .success = await engine.request(.midiUnplug(name: name)) else { return XCTFail("unplug") }
        await soon("the app no longer lists \(name)") {
            !(self.store.midiDevices?.outputs.contains(name) ?? true)
                && !(self.store.midiDevices?.inputs.contains(name) ?? true)
        }
    }

    /// The input device `device` sends `bytes`, as soon as the engine has it open.
    func receive(_ bytes: [UInt8], from device: String = "Keys") async {
        await soon("the engine took the message") {
            guard case .success = await self.engine.request(.midiPlay(device: device, bytes: bytes)) else {
                return false
            }
            return true
        }
        try? await play(0.05)
    }

    /// What the output devices got since the last look.
    func sent() async -> [MidiSentMessage] {
        guard case .success(let ok) = await engine.request(.midiSent), case .midiSent(let list)? = ok.data else {
            XCTFail("midi_sent")
            return []
        }
        return list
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

    /// Types `text` in `field` of `window` and presses Return.
    func type(_ text: String, in field: NSTextField, window: NSWindow? = nil) throws {
        let window = try XCTUnwrap(window ?? wc.window)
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
        // In the workspace window Return gives the keys back, so Space is GO again.
        if window === wc.window { XCTAssertFalse(window.firstResponder is NSText, "Return gave the keys back") }
        window.makeFirstResponder(nil)
    }

    /// The settings window on `page`.
    func settings(_ page: SettingsPage) async -> WorkspaceSettingsWindowController {
        await wc.showSettings(page: page).value
        let sc = wc.settingsWindow
        addTeardownBlock { @MainActor in sc.close() }
        sc.window?.layoutIfNeeded()
        return sc
    }

    /// Adds a cue of `kind` as the toolbar does; it is selected and shown.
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

    /// A MIDI cue on a patch to the output `device`, shown on its Settings tab.
    func midiCue(to device: String) async throws -> ModelID {
        await plug(device)
        let sc = await settings(.midi)
        sc.midiPane.addButton.performClick(nil)
        await soon("a patch on \(device)") { sc.midiPane.devicePopups.first?.titleOfSelectedItem == device }
        sc.close()
        let id = try await add(.midi)
        await show(id, tab: "midi")
        await soon("the cue sends to the patch") {
            self.wc.inspector.midiPanel.patchPopup.titleOfSelectedItem == device
        }
        return id
    }

    /// GO on `id`; the playhead and the selection move on, so the inspector is brought back to its MIDI tab.
    func goOn(_ id: ModelID) async throws {
        wc.cueList.selectAsUser([id])
        await soon("standing by on it") { self.playhead == id }
        try await go()
        await show(id, tab: "midi")
    }

    var panel: MidiCuePanel { wc.inspector.midiPanel }
    var trigger: MidiTriggerRow { wc.inspector.midiTrigger }

    // MARK: What the window shows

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

    func overrideMark(_ id: ModelID) -> Bool {
        guard let cell = cueCell(id, "status") else { return false }
        return !cell.images[2].isHidden && cell.images[2].accessibilityIdentifier() == "cue-override"
    }

    var playhead: ModelID? { wc.cueList.listID.flatMap { store.playheads[$0] } }

    // MARK: F1 devices listed

    /// A show with no MIDI patch and one output present: the MIDI Outputs page adds a patch on it, its pop-up
    /// lists the device, "no device" reads as unset, and the patch can be named.
    func testDevicesListed() async throws {
        try await newWorkspace()
        await plug("Desk Out")
        let sc = await settings(.midi)
        let pane = sc.midiPane
        XCTAssertEqual(sc.shownPage, .midi)
        XCTAssertEqual(pane.nameFields.count, 0, "a new workspace with no output had no patch")
        pane.addButton.performClick(nil)
        await soon("a row") { pane.devicePopups.count == 1 }
        let popup = try XCTUnwrap(pane.devicePopups.first)
        XCTAssertEqual(popup.itemTitles, [loc("settings.midi.noDevice"), "Desk Out"])
        XCTAssertEqual(popup.titleOfSelectedItem, "Desk Out")
        XCTAssertEqual(pane.nameFields.first?.stringValue, "Desk Out", "named after its device")
        choose(popup, loc("settings.midi.noDevice"))
        await soon("unset") { self.store.model?.midiPatches.first?.raw["device"] == .null }
        XCTAssertEqual(popup.titleOfSelectedItem, loc("settings.midi.noDevice"))
        try type("Lighting desk", in: try XCTUnwrap(pane.nameFields.first), window: sc.window)
        await soon("renamed") { self.store.model?.midiPatches.first?.raw["name"]?.stringValue == "Lighting desk" }
        XCTAssertEqual(pane.nameFields.first?.stringValue, "Lighting desk")
    }

    // MARK: F2 new workspace gets patches

    func testNewWorkspaceGetsPatches() async throws {
        await assertEventually { self.app.session.appClient.state == .connected }
        guard case .success = await engine.request(.midiPlug(name: "Out A", output: true)),
            case .success = await engine.request(.midiPlug(name: "Out B", output: true))
        else { return XCTFail("plug") }
        await assertEventually("the engine lists both") {
            guard case .success(let ok) = await self.engine.request(.listMidiDevices),
                case .midiDevices(_, let outputs)? = ok.data
            else { return false }
            return outputs == ["Out A", "Out B"]
        }
        try await newWorkspace()
        let sc = await settings(.midi)
        await soon("one patch per output") { sc.midiPane.nameFields.map(\.stringValue) == ["Out A", "Out B"] }
        XCTAssertEqual(sc.midiPane.devicePopups.map(\.titleOfSelectedItem), ["Out A", "Out B"])
        // New Patch takes the first output no patch has yet; with every output patched, the first.
        await plug("Out C")
        sc.midiPane.addButton.performClick(nil)
        await soon("a patch on the new output") {
            sc.midiPane.devicePopups.map(\.titleOfSelectedItem) == ["Out A", "Out B", "Out C"]
        }
        XCTAssertEqual(sc.midiPane.nameFields.last?.stringValue, "Out C")
        sc.midiPane.addButton.performClick(nil)
        await soon("all patched: the first output") {
            sc.midiPane.devicePopups.map(\.titleOfSelectedItem) == ["Out A", "Out B", "Out C", "Out A"]
        }
        XCTAssertEqual(sc.midiPane.nameFields.last?.stringValue, "Out A 2")
    }

    // MARK: F3 output patch edits

    /// Drags a row's handle with real mouse events and lets go at `target`'s top half, holding Option for a copy.
    private func drag(_ grip: MidiPatchGrip, onto target: NSTextField, option: Bool, in window: NSWindow) throws {
        let start = grip.convert(NSPoint(x: grip.bounds.midX, y: grip.bounds.midY), to: nil)
        let end = target.convert(NSPoint(x: target.bounds.midX, y: target.bounds.midY), to: nil)
        let above = NSPoint(x: end.x, y: end.y + target.bounds.height / 4)
        func event(_ type: NSEvent.EventType, _ at: NSPoint) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: option ? [.option] : [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        grip.mouseDown(with: try event(.leftMouseDown, start))
        grip.mouseDragged(with: try event(.leftMouseDragged, above))
        grip.mouseUp(with: try event(.leftMouseUp, above))
    }

    func testOutputPatchEdits() async throws {
        try await newWorkspace()
        for name in ["A", "B", "C"] {
            _ = await store.send(
                command: .addMidiPatch(
                    MidiSettingsPane.patchJSON(name: name, device: nil), index: store.model?.midiPatches.count ?? 0))
        }
        let sc = await settings(.midi)
        let pane = sc.midiPane
        let window = try XCTUnwrap(sc.window)
        func names() -> [String] { pane.nameFields.map(\.stringValue) }
        await soon("three rows") { names() == ["A", "B", "C"] }
        window.layoutIfNeeded()
        // B above A.
        try drag(pane.grips[1], onto: pane.nameFields[0], option: false, in: window)
        await soon("B moved above A") { names() == ["B", "A", "C"] }
        window.layoutIfNeeded()
        // An Option-drag of C onto B: a copy there.
        try drag(pane.grips[2], onto: pane.nameFields[0], option: true, in: window)
        await soon("a copy of C first") { names() == ["C copy", "B", "A", "C"] }
        // A's remove button.
        pane.removeButtons[2].performClick(nil)
        await soon("A removed") { names() == ["C copy", "B", "C"] }
        // Each step undoes.
        _ = await store.undo()
        await soon("A back") { names() == ["C copy", "B", "A", "C"] }
        _ = await store.undo()
        await soon("the copy gone") { names() == ["B", "A", "C"] }
        _ = await store.undo()
        await soon("the first order") { names() == ["A", "B", "C"] }
        // A patch a MIDI cue sends through is kept, the refusal naming both in words.
        let cue = try await add(.midi)
        await soon("the cue sends to A") {
            self.store.model?.cue(cue)?.raw["kind"]?["patch"]?.stringValue
                == self.store.model?.midiPatches.first?.id.raw
        }
        let model = try XCTUnwrap(store.model)
        let shown = try XCTUnwrap(model.cue(cue))
        let title = [shown.number, model.listName(shown)].compactMap { $0 }.filter { !$0.isEmpty }.joined(
            separator: " ")
        pane.removeButtons[0].performClick(nil)
        XCTAssertEqual(pane.messageLabel.stringValue, String(format: loc("settings.midi.patchInUse"), "A", title))
        try await play(0.1)
        XCTAssertEqual(names(), ["A", "B", "C"], "A is kept")
        // The refusal goes once the patches change.
        pane.move(try XCTUnwrap(store.model?.midiPatches[1].id), to: 0, copy: false)
        await soon("B first") { names() == ["B", "A", "C"] }
        XCTAssertEqual(pane.messageLabel.stringValue, "")
    }

    // MARK: F4 device unplugged while a show runs

    func testDeviceUnpluggedWhileAShowRuns() async throws {
        try await newWorkspace()
        let cue = try await midiCue(to: "Synth")
        let wait = try await add(.wait)
        _ = await sent()
        await unplug("Synth")
        await soon("the cue is broken naming the device") { self.brokenTip(cue)?.contains("Synth") == true }
        await show(cue, tab: "midi")
        let log = wc.logWindow
        await soon("a warning row names the device") {
            await log.refresh()
            return log.rows.contains { $0.level == .warn && $0.message.contains("Synth") }
        }
        XCTAssertTrue(panel.problemLabel.stringValue.contains("Synth"), panel.problemLabel.stringValue)
        let sc = await settings(.midi)
        XCTAssertFalse(sc.midiPane.missingMarks[0].isHidden, "the patch row is marked")
        XCTAssertEqual(
            sc.midiPane.devicePopups[0].titleOfSelectedItem, String(format: loc("settings.midi.notConnected"), "Synth"),
            "the saved device is kept by name")
        // GO on it sends nothing; the next cue still runs.
        wc.cueList.selectAsUser([cue])
        try await go()
        try await play(0.1)
        let none = await sent()
        XCTAssertEqual(none.count, 0)
        wc.cueList.selectAsUser([wait])
        try await go()
        await soon("the show goes on") { self.running(wait) }
        // Back: the mark clears with no restart and GO sends.
        await plug("Synth")
        await soon("no longer broken") { self.brokenTip(cue) == nil }
        await soon("the patch row is plain again") { sc.midiPane.missingMarks[0].isHidden }
        wc.cueList.selectAsUser([cue])
        try await go()
        await soon("the note went to Synth") {
            let got = await self.sent()
            return got.contains { $0.device == "Synth" && $0.bytes == [0x90, 60, 64] }
        }
    }

    // MARK: F6 cue trigger fires once

    func testCueTriggerFiresOnce() async throws {
        try await newWorkspace()
        let first = try await add(.wait)
        let second = try await add(.wait)
        await plug("Keys", output: false)
        await show(second, tab: "triggers")
        trigger.check.performClick(nil)
        await soon("on") { self.store.model?.cue(second)?.raw["triggers"]?["midi"]?["enabled"] == .bool(true) }
        try type("1", in: trigger.byte1Field)
        try type("127", in: trigger.byte2Field)
        choose(trigger.channelPopup, loc("inspector.midiTrigger.anyChannel"))
        await soon("the trigger is set") {
            MidiTriggerSpec(json: self.store.model?.cue(second)?.raw["triggers"]?["midi"])
                == {
                    var t = MidiTriggerSpec()
                    t.enabled = true
                    t.byte1 = .value(1)
                    t.byte2 = .value(127)
                    t.channel = .any
                    return t
                }()
        }
        XCTAssertEqual(trigger.byte1Field.stringValue, "1")
        XCTAssertEqual(trigger.byte2Field.stringValue, "127")
        wc.cueList.selectAsUser([first])
        await soon("cue 1 stands by") { self.playhead == first }
        await receive([0x94, 1, 127])
        await soon("cue 2 runs") { self.running(second) }
        XCTAssertEqual(playhead, first, "the playhead stays")
        XCTAssertFalse(running(first))
        XCTAssertEqual(status(second), loc("cue.state.running"))
        // Once: the trigger log has one start of it.
        let log = wc.logWindow
        await log.refresh()
        XCTAssertEqual(log.rows.filter { $0.kind == "cue_start" }.count, 1, "\(log.rows)")
    }

    // MARK: F9 capture a trigger

    func testCaptureATrigger() async throws {
        try await newWorkspace()
        let cue = try await add(.wait)
        await plug("Keys", output: false)
        await show(cue, tab: "triggers")
        trigger.check.performClick(nil)
        await soon("on") { self.store.model?.cue(cue)?.raw["triggers"]?["midi"]?["enabled"] == .bool(true) }
        wc.window?.layoutIfNeeded()
        let channelAt = trigger.channelPopup.convert(trigger.channelPopup.bounds, to: nil)
        trigger.captureButton.performClick(nil)
        wc.window?.layoutIfNeeded()
        XCTAssertEqual(
            trigger.channelPopup.convert(trigger.channelPopup.bounds, to: nil), channelAt,
            "Waiting… moves nothing after it")
        XCTAssertEqual(trigger.byte1Field.stringValue, loc("midi.capture.waiting"))
        XCTAssertEqual(trigger.byte2Field.stringValue, loc("midi.capture.waiting"))
        await soon("the engine waits") { self.store.document?.midiCapture != nil }
        await receive([0x91, 64, 100])
        await soon("the fields filled") { self.trigger.byte1Field.stringValue == "64" }
        XCTAssertEqual(trigger.byte2Field.stringValue, "100")
        XCTAssertEqual(trigger.commandPopup.titleOfSelectedItem, loc("midi.command.note_on"))
        XCTAssertEqual(
            trigger.channelPopup.titleOfSelectedItem, String(format: loc("settings.midiControls.channelN"), 2))
        XCTAssertEqual(trigger.captureButton.state, .off, "capturing ended")
        // Capture again, then again: cancelled, nothing changes.
        let before = store.model?.cue(cue)?.raw["triggers"]
        trigger.captureButton.performClick(nil)
        trigger.captureButton.performClick(nil)
        await soon("the engine's wait ended") { self.store.document?.midiCapture == nil }
        XCTAssertEqual(trigger.byte1Field.stringValue, "64")
        XCTAssertEqual(store.model?.cue(cue)?.raw["triggers"], before)
        // The controls page's rows capture the same way.
        let sc = await settings(.midiControls)
        let pane = sc.midiControlsPane
        try XCTUnwrap(pane.captureButtons[.go]).performClick(nil)
        XCTAssertEqual(pane.byte1Fields[.go]?.stringValue, loc("midi.capture.waiting"))
        await soon("the engine waits") { self.store.document?.midiCapture != nil }
        await receive([0xB0, 7, 127])
        await soon("the row filled") { pane.byte1Fields[.go]?.stringValue == "7" }
        XCTAssertEqual(pane.commandPopups[.go]?.titleOfSelectedItem, loc("midi.command.control_change"))
        XCTAssertEqual(pane.byte2Fields[.go]?.stringValue, "127")
        // With the workspace on channel 3, a message on another channel leaves the row waiting and says why.
        choose(pane.channelPopup, String(format: loc("settings.midiControls.channelN"), 3))
        await soon("channel 3") { pane.controls.channel == 3 }
        try XCTUnwrap(pane.captureButtons[.panicAll]).performClick(nil)
        await soon("the engine waits") { self.store.document?.midiCapture != nil }
        await receive([0xB1, 21, 80])
        await soon("the reason is given") {
            pane.messageLabel.stringValue == String(format: loc("settings.midiControls.captureOtherChannel"), 2, 3)
        }
        XCTAssertEqual(pane.byte1Fields[.panicAll]?.stringValue, loc("midi.capture.waiting"))
        await soon("still waiting in the engine") { self.store.document?.midiCapture != nil }
        await receive([0xB2, 22, 81])
        await soon("filled from the message on channel 3") { pane.byte1Fields[.panicAll]?.stringValue == "22" }
        XCTAssertEqual(pane.messageLabel.stringValue, "")
        // A cue's trigger takes the channel the message came on, whatever the workspace listens on.
        sc.close()
        await show(cue, tab: "triggers")
        trigger.captureButton.performClick(nil)
        await soon("the engine waits") { self.store.document?.midiCapture != nil }
        await receive([0x94, 50, 60])
        await soon("the trigger filled") { self.trigger.byte1Field.stringValue == "50" }
        XCTAssertEqual(
            trigger.channelPopup.titleOfSelectedItem, String(format: loc("settings.midiControls.channelN"), 5))
    }

    /// A capture started on one cue ends when another cue is shown: the next message sets neither cue, and
    /// the cue shown now is not waiting.
    func testCaptureEndsWhenAnotherCueIsShown() async throws {
        try await newWorkspace()
        let first = try await add(.wait)
        let second = try await add(.wait)
        await plug("Keys", output: false)
        for cue in [first, second] {
            await show(cue, tab: "triggers")
            trigger.check.performClick(nil)
            await soon("on") { self.store.model?.cue(cue)?.raw["triggers"]?["midi"]?["enabled"] == .bool(true) }
        }
        await show(first, tab: "triggers")
        let before = [first, second].map { store.model?.cue($0)?.raw["triggers"] }
        trigger.captureButton.performClick(nil)
        await soon("the engine waits") { self.store.document?.midiCapture != nil }
        await show(second, tab: "triggers")
        XCTAssertEqual(trigger.captureButton.state, .off, "the cue shown now is not waiting")
        XCTAssertNotEqual(trigger.byte1Field.stringValue, loc("midi.capture.waiting"))
        await soon("the engine's wait ended") { self.store.document?.midiCapture == nil }
        await receive([0x91, 64, 100])
        try await play(0.1)
        XCTAssertEqual([first, second].map { store.model?.cue($0)?.raw["triggers"] }, before, "neither cue changed")
        XCTAssertNotEqual(trigger.byte1Field.stringValue, "64")
    }

    // MARK: F10 trigger in Show Mode and while playing

    func testTriggerInShowModeAndWhilePlaying() async throws {
        try await newWorkspace()
        let playing = try await add(.wait)
        let cue = try await add(.wait)
        await plug("Keys", output: false)
        await show(cue, tab: "triggers")
        trigger.check.performClick(nil)
        await soon("on") { self.store.model?.cue(cue)?.raw["triggers"]?["midi"]?["enabled"] == .bool(true) }
        try type("62", in: trigger.byte1Field)
        await soon("note 62") { self.store.model?.cue(cue)?.raw["triggers"]?["midi"]?["byte1"] == .string("62") }
        choose(wc.inspector.secondTriggerPopup, loc("inspector.secondTrigger.stop"))
        await soon("stops") { self.store.model?.cue(cue)?.raw["second_trigger"] == .string("stop") }
        wc.cueList.selectAsUser([playing])
        try await go()
        await soon("cue 3 plays") { self.running(playing) }
        wc.setShowMode(true)
        await soon("Show Mode") { self.wc.isShowMode && self.store.showMode }
        await show(cue, tab: "triggers")
        XCTAssertFalse(trigger.check.isEnabled, "trigger edits are locked")
        XCTAssertFalse(trigger.byte1Field.isEnabled)
        XCTAssertFalse(trigger.captureButton.isEnabled)
        await receive([0x90, 62, 90])
        await soon("the note fired it") { self.running(cue) }
        XCTAssertNil(NSApp.modalWindow)
        XCTAssertTrue(running(playing), "the playing cue goes on")
        await receive([0x90, 62, 0])
        await receive([0x90, 62, 90])
        await soon("its second trigger stopped it") { !self.running(cue) }
    }

    // MARK: F11 workspace controls by note, CC and program

    /// The thin line beside each group of controls runs the height of the group's rows.
    func testTheLinesBesideTheMidiControlsRunTheHeightOfTheirGroups() async throws {
        try await newWorkspace()
        let sc = await settings(.midiControls)
        let grid = try XCTUnwrap(sc.midiControlsPane.view.arrangedSubviews.compactMap { $0 as? NSGridView }.first)
        try assertGroupLines(in: grid, column: 5, rowsAbove: 1)
    }

    func testWorkspaceControlsByNoteCcAndProgram() async throws {
        try await newWorkspace()
        let first = try await add(.wait)
        let second = try await add(.wait)
        await plug("Keys", output: false)
        let sc = await settings(.midiControls)
        let pane = sc.midiControlsPane
        let window = try XCTUnwrap(sc.window)
        pane.musicalCheck.performClick(nil)
        await soon("on") { pane.controls.musical }
        choose(try XCTUnwrap(pane.commandPopups[.go]), loc("midi.command.note_on"))
        await soon("a GO row") { pane.controls.controls[.go]?.command == .noteOn }
        try type("60", in: try XCTUnwrap(pane.byte1Fields[.go]), window: window)
        try type("", in: try XCTUnwrap(pane.byte2Fields[.go]), window: window)
        choose(try XCTUnwrap(pane.commandPopups[.panicAll]), loc("midi.command.control_change"))
        await soon("a Panic All row") { pane.controls.controls[.panicAll] != nil }
        try type("7", in: try XCTUnwrap(pane.byte1Fields[.panicAll]), window: window)
        try type("127", in: try XCTUnwrap(pane.byte2Fields[.panicAll]), window: window)
        choose(try XCTUnwrap(pane.commandPopups[.playheadNext]), loc("midi.command.program_change"))
        try type("4", in: try XCTUnwrap(pane.byte1Fields[.playheadNext]), window: window)
        await soon("the rows are kept: \(pane.messageLabel.stringValue)") {
            let c = MidiControlsSpec(json: self.store.model?.settings["midi_controls"]).controls
            return c[.go] == MidiControlSpec(command: .noteOn, byte1: .value(60), byte2: .any)
                && c[.panicAll] == MidiControlSpec(command: .controlChange, byte1: .value(7), byte2: .value(127))
                && c[.playheadNext]?.byte1 == .value(4)
        }
        XCTAssertEqual(pane.byte2Fields[.go]?.stringValue, loc("midi.byte.any"))
        XCTAssertFalse(try XCTUnwrap(pane.byte2Fields[.playheadNext]).isEnabled, "a program change has one byte")
        wc.cueList.selectAsUser([first])
        await soon("cue 1 stands by") { self.playhead == first }
        // Program change 4: Playhead Next.
        await receive([0xC0, 4])
        await soon("the playhead moved on") { self.playhead == second }
        // Note on 60: GO.
        await receive([0x90, 60, 20])
        await soon("GO started the standing-by cue") { self.running(second) }
        // CC 7 at 127: Panic All.
        await receive([0xB0, 7, 127])
        await soon("panic") { !self.running(second) }
        // An unmapped message does nothing; with the box off no row acts.
        pane.musicalCheck.performClick(nil)
        await soon("off") { !pane.controls.musical }
        wc.cueList.selectAsUser([first])
        await soon("cue 1 stands by") { self.playhead == first }
        await receive([0x90, 60, 20])
        try await play(0.1)
        XCTAssertFalse(running(first), "the box off silences every row")
        // A set channel ignores another.
        pane.musicalCheck.performClick(nil)
        choose(pane.channelPopup, String(format: loc("settings.midiControls.channelN"), 3))
        await soon("channel 3") { pane.controls.channel == 3 && pane.controls.musical }
        await receive([0x93, 60, 20])
        try await play(0.1)
        XCTAssertFalse(running(first), "channel 4 is not the workspace's")
        await receive([0x92, 60, 20])
        await soon("channel 3 is") { self.running(first) }
        // The sequence rows: Playhead Previous Sequence by program change 9.
        choose(try XCTUnwrap(pane.commandPopups[.playheadPreviousSequence]), loc("midi.command.program_change"))
        try type("9", in: try XCTUnwrap(pane.byte1Fields[.playheadPreviousSequence]), window: window)
        await soon("a sequence row") {
            MidiControlsSpec(json: self.store.model?.settings["midi_controls"]).controls[.playheadPreviousSequence]
                == MidiControlSpec(command: .programChange, byte1: .value(9), byte2: .any)
        }
        await soon("standing by on cue 2") { self.playhead == second }
        await receive([0xC2, 9])
        await soon("back one sequence") { self.playhead == first }
    }

    // MARK: F12 workspace controls survive a narrow window

    func testWorkspaceControlsSurviveANarrowWindow() async throws {
        try await newWorkspace()
        await plug("Keys", output: false)
        let sc = await settings(.midiControls)
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        window.layoutIfNeeded()
        let pane = sc.midiControlsPane
        let page = pane.view.convert(pane.view.bounds, to: nil)
        for action in OscControlAction.allCases {
            let views: [NSView] = [
                pane.commandPopups[action], pane.byte1Fields[action], pane.byte2Fields[action],
                pane.captureButtons[action],
            ].compactMap { $0 }
            XCTAssertEqual(views.count, 4)
            let frames = views.map { $0.convert($0.bounds, to: nil) }
            for (n, f) in frames.enumerated() {
                XCTAssertTrue(page.insetBy(dx: -1, dy: -1).contains(f), "\(action) \(n) \(f) in \(page)")
                XCTAssertGreaterThan(f.width, 20, "\(action) \(n) not squeezed")
                for g in frames[(n + 1)...] { XCTAssertFalse(f.insetBy(dx: 1, dy: 1).intersects(g), "\(action)") }
            }
        }
        // A captured message fills its row in the narrow window too.
        try XCTUnwrap(pane.captureButtons[.resetAll]).performClick(nil)
        await soon("the engine waits") { self.store.document?.midiCapture != nil }
        await receive([0x90, 10, 1])
        await soon("filled") { pane.byte1Fields[.resetAll]?.stringValue == "10" }
    }

    // MARK: F13 MSC GO/STOP/RESUME with device ID

    func testMscGoStopResumeWithDeviceId() async throws {
        try await newWorkspace()
        let first = try await add(.wait)
        let second = try await add(.wait)
        await plug("Keys", output: false)
        let sc = await settings(.midiControls)
        let pane = sc.midiControlsPane
        pane.mscCheck.performClick(nil)
        try type("5", in: pane.mscDeviceField, window: sc.window)
        await soon("MSC on device 5") { pane.controls.msc && pane.controls.mscDeviceID == 5 }
        try type("200", in: pane.mscDeviceField, window: sc.window)
        XCTAssertEqual(pane.messageLabel.stringValue, loc("settings.midiControls.badDevice"))
        XCTAssertEqual(pane.mscDeviceField.stringValue, "5")
        wc.cueList.selectAsUser([first])
        await soon("cue 1 stands by") { self.playhead == first }
        // To device 6: nothing.
        await receive([0xF0, 0x7F, 6, 0x02, 0x01, 0x01, 0xF7])
        try await play(0.1)
        XCTAssertFalse(running(first))
        // GO to 5: the standing-by cue starts and the playhead moves.
        await receive([0xF0, 0x7F, 5, 0x02, 0x01, 0x01, 0xF7])
        await soon("GO") { self.running(first) && self.playhead == second }
        // STOP pauses all; RESUME resumes.
        await receive([0xF0, 0x7F, 127, 0x02, 0x01, 0x02, 0xF7])
        await soon("paused") { self.store.cueStates[first]?.state == .paused }
        await receive([0xF0, 0x7F, 5, 0x02, 0x01, 0x03, 0xF7])
        await soon("resumed") { self.running(first) }
    }

    // MARK: F15 MIDI cue voice messages

    func testMidiCueVoiceMessages() async throws {
        try await newWorkspace()
        let cue = try await midiCue(to: "Synth")
        _ = await sent()
        XCTAssertEqual(panel.commandPopup.titleOfSelectedItem, loc("midi.command.note_on"))
        XCTAssertEqual([panel.channelField, panel.byte1Field, panel.byte2Field].map(\.stringValue), ["1", "60", "64"])
        XCTAssertEqual(
            cueCell(cue, "name")?.label.stringValue,
            String(format: loc("midi.summary.voice"), loc("midi.command.note_on")))
        // Send Now: sent once, the playhead and the cue's state stay.
        let head = playhead
        panel.sendButton.performClick(nil)
        await soon("sent once") {
            let got = await self.sent()
            return got.map(\.bytes) == [[0x90, 60, 64]]
        }
        XCTAssertEqual(playhead, head)
        XCTAssertFalse(running(cue))
        // Each command with channel 3 and its bytes.
        try type("3", in: panel.channelField)
        for (title, expected) in [
            ("note_off", [UInt8(0x82), 60, 64]), ("program_change", [0xC2, 60]), ("control_change", [0xB2, 60, 64]),
            ("key_pressure", [0xA2, 60, 64]), ("channel_pressure", [0xD2, 60]), ("pitch_bend", [0xE2, 0, 64]),
        ] {
            choose(panel.commandPopup, loc("midi.command.\(title)"))
            await soon(title) { self.store.model?.cue(cue)?.raw["kind"]?["command"] == .string(title) }
            try await goOn(cue)
            await soon("\(title) sent") {
                let got = await self.sent()
                return got.map(\.bytes) == [expected]
            }
        }
        // No patch: broken, GO sends nothing.
        choose(panel.patchPopup, loc("inspector.midi.noPatch"))
        await soon("broken") { self.brokenTip(cue)?.contains(loc("problem.midi_patch_unset")) == true }
        try await goOn(cue)
        try await play(0.1)
        let none = await sent()
        XCTAssertEqual(none.count, 0)
    }

    // MARK: F16 controller fade over time

    func testControllerFadeOverTime() async throws {
        try await newWorkspace()
        let cue = try await midiCue(to: "Synth")
        choose(panel.commandPopup, loc("midi.command.control_change"))
        await soon("control change") { !(self.panel.fadeCheck.superview?.isHidden ?? true) }
        try type("0", in: panel.byte2Field)
        panel.fadeCheck.performClick(nil)
        await soon("fade on") { self.panel.durationField.isEnabled }
        try type("2", in: panel.durationField)
        try type("100", in: panel.fadeToField)
        await soon("the cue has a duration") { self.cueCell(cue, "duration")?.label.stringValue == CueTime.format(2) }
        _ = await sent()
        try await goOn(cue)
        await soon("running") { self.running(cue) }
        var values: [UInt8] = []
        for _ in 0..<25 {
            try await play(0.1)
            values += await sent().map { $0.bytes.last ?? 0 }
        }
        XCTAssertEqual(values.first, 0, "\(values)")
        XCTAssertEqual(values.last, 100, "\(values)")
        XCTAssertEqual(values, values.sorted(), "never going backwards")
        XCTAssertTrue(values.allSatisfy { $0 <= 127 })
        await soon("ended") { !self.running(cue) }
        // Fade off: one message, no duration.
        panel.fadeCheck.performClick(nil)
        await soon("fade off") {
            self.store.model?.cue(cue)?.raw["kind"]?["fade"] == .bool(false) && !self.panel.durationField.isEnabled
        }
        XCTAssertNotEqual(cueCell(cue, "duration")?.label.stringValue, CueTime.format(2), "no duration")
        try await goOn(cue)
        await soon("one message") {
            let got = await self.sent()
            return got.map(\.bytes) == [[0xB0, 60, 0]]
        }
    }

    // MARK: F17 MSC cue

    func testMscCue() async throws {
        try await newWorkspace()
        let cue = try await midiCue(to: "Desk")
        choose(panel.typePopup, loc("inspector.midi.type.msc"))
        await soon("MSC") { self.store.model?.cue(cue)?.raw["kind"]?["message_type"] == .string("msc") }
        XCTAssertEqual(panel.formatPopup.titleOfSelectedItem, loc("midi.msc.format.lighting"))
        XCTAssertEqual(
            panel.mscCommandPopup.itemTitles, MscCommand.allCases.map { loc($0.titleKey) }, "every command QLab answers"
        )
        try type("3", in: panel.mscDeviceField)
        try type("12", in: panel.qNumberField)
        try type("2", in: panel.qListField)
        await soon("set") { self.store.model?.cue(cue)?.raw["kind"]?["q_list"] == .string("2") }
        _ = await sent()
        try await goOn(cue)
        await soon("one framed MSC") {
            let got = await self.sent()
            return got.map(\.bytes) == [[0xF0, 0x7F, 3, 0x02, 0x01, 0x01, 0x31, 0x32, 0x00, 0x32, 0xF7]]
        }
        try type("127", in: panel.mscDeviceField)
        await soon("127 taken") { self.store.model?.cue(cue)?.raw["kind"]?["msc_device_id"]?.doubleValue == 127 }
        try type("128", in: panel.mscDeviceField)
        XCTAssertEqual(
            wc.inspector.messageLabel.stringValue, String(format: loc("inspector.midi.numberRefused"), 0, 127))
        XCTAssertEqual(panel.mscDeviceField.stringValue, "127")
        // A cue number core would refuse: the field shows the cue's again and the reason is given.
        try type(String(repeating: "1", count: MscField.maxLength + 1), in: panel.qNumberField)
        XCTAssertEqual(
            wc.inspector.messageLabel.stringValue,
            String(format: loc("inspector.midi.mscFieldLong"), MscField.maxLength))
        XCTAssertEqual(panel.qNumberField.stringValue, "12")
        try type("1é", in: panel.qListField)
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.midi.mscFieldCharacters"))
        XCTAssertEqual(panel.qListField.stringValue, "2")
        try await play(0.1)
        XCTAssertEqual(store.model?.cue(cue)?.raw["kind"]?["q_number"], .string("12"))
    }

    // MARK: F18 SysEx text checked

    func testSysexTextChecked() async throws {
        try await newWorkspace()
        let cue = try await midiCue(to: "Desk")
        choose(panel.typePopup, loc("inspector.midi.type.sysex"))
        await soon("SysEx") { self.store.model?.cue(cue)?.raw["kind"]?["message_type"] == .string("sysex") }
        await soon("an empty message is broken") {
            self.brokenTip(cue)?.contains(loc("problem.midi_sysex_invalid.empty")) == true
        }
        try type("43 10 3E 0D", in: panel.sysexField)
        await soon("accepted") { self.brokenTip(cue) == nil && self.panel.problemLabel.isHidden }
        _ = await sent()
        try await goOn(cue)
        await soon("sent framed") {
            let got = await self.sent()
            return got.map(\.bytes) == [[0xF0, 0x43, 0x10, 0x3E, 0x0D, 0xF7]]
        }
        for (text, reason) in [
            ("43 1G", "invalid_characters"), ("43 1", "odd_digits"), ("43 80", "status_byte"),
        ] {
            try type(text, in: panel.sysexField)
            let words = loc("problem.midi_sysex_invalid.\(reason)")
            await soon(reason) {
                self.brokenTip(cue)?.contains(words) == true && self.panel.problemLabel.stringValue == words
            }
        }
    }

    // MARK: F19 overrides

    func testOverrides() async throws {
        try await newWorkspace()
        let cue = try await midiCue(to: "Synth")
        await plug("Keys", output: false)
        let target = try await add(.wait)
        await show(target, tab: "triggers")
        trigger.check.performClick(nil)
        await soon("on") { self.store.model?.cue(target)?.raw["triggers"]?["midi"]?["enabled"] == .bool(true) }
        app.showOverrideControls()
        await soon("the panel shows the engine's state") {
            try? await self.play(0.3)
            return self.app.overrides.midiSwitches[.voiceOut]?.isEnabled == true
        }
        // Voice out off: the note cue runs and sends nothing, marked red.
        try XCTUnwrap(app.overrides.midiSwitches[.voiceOut]).performClick(nil)
        await soon("the mark") {
            try? await self.play(0.3)
            return self.overrideMark(cue)
        }
        XCTAssertFalse(wc.footer.overrideLabel.isHidden)
        _ = await sent()
        let dirty = store.document?.dirty
        wc.cueList.selectAsUser([cue])
        try await go()
        try await play(0.1)
        let held = await sent()
        XCTAssertEqual(held.count, 0)
        XCTAssertEqual(store.document?.dirty, dirty, "the switch is not a show edit")
        // The other kinds switch apart: an MSC cue still sends.
        XCTAssertEqual(app.overrides.midiSwitches[.mscOut]?.state, .on)
        // On again: it sends.
        try XCTUnwrap(app.overrides.midiSwitches[.voiceOut]).performClick(nil)
        await soon("the mark goes") {
            try? await self.play(0.3)
            return !self.overrideMark(cue)
        }
        wc.cueList.selectAsUser([cue])
        try await go()
        await soon("sent again") { await self.sent().count == 1 }
        // MSC and SysEx out: each switch holds back its own kind, and the other still sends.
        let msc = try await add(.midi)
        await show(msc, tab: "midi")
        choose(panel.typePopup, loc("inspector.midi.type.msc"))
        await soon("MSC") { self.store.model?.cue(msc)?.raw["kind"]?["message_type"] == .string("msc") }
        let sysex = try await add(.midi)
        await show(sysex, tab: "midi")
        choose(panel.typePopup, loc("inspector.midi.type.sysex"))
        try type("43 10", in: panel.sysexField)
        await soon("SysEx set") { self.store.model?.cue(sysex)?.raw["kind"]?["sysex"] == .string("43 10") }
        let mscBytes: [UInt8] = [0xF0, 0x7F, 0, 0x02, 0x01, 0x01, 0xF7]
        let sysexBytes: [UInt8] = [0xF0, 0x43, 0x10, 0xF7]
        func goSends(_ id: ModelID) async throws -> [[UInt8]] {
            _ = await sent()
            wc.cueList.selectAsUser([id])
            await soon("standing by") { self.playhead == id }
            try await go()
            try await play(0.1)
            return await sent().map(\.bytes)
        }
        for (key, held, other, otherBytes) in [
            (MidiOverrideSwitch.mscOut, msc, sysex, sysexBytes), (.sysexOut, sysex, msc, mscBytes),
        ] {
            try XCTUnwrap(app.overrides.midiSwitches[key]).performClick(nil)
            await soon("\(key) marked") {
                try? await self.play(0.3)
                return self.overrideMark(held)
            }
            XCTAssertFalse(overrideMark(other), "\(key) leaves the other kind alone")
            let none = try await goSends(held)
            XCTAssertEqual(none, [], "\(key) off: nothing sent")
            let still = try await goSends(other)
            XCTAssertEqual(still, [otherBytes], "\(key) off: the other kind sends")
            try XCTUnwrap(app.overrides.midiSwitches[key]).performClick(nil)
            await soon("\(key) mark gone") {
                try? await self.play(0.3)
                return !self.overrideMark(held)
            }
            let again = try await goSends(held)
            XCTAssertEqual(again, [held == msc ? mscBytes : sysexBytes], "\(key) on: sent")
        }
        // Voice in off: a trigger does nothing and the footer says so.
        try XCTUnwrap(app.overrides.midiSwitches[.voiceIn]).performClick(nil)
        await soon("the footer says it") {
            try? await self.play(0.3)
            return !self.wc.footer.overrideLabel.isHidden
                && self.wc.footer.overrideLabel.stringValue.contains(loc("footer.overrideInput"))
        }
        await receive([0x90, 60, 100])
        try await play(0.1)
        XCTAssertFalse(running(target), "the input override holds the trigger back")
    }

    // MARK: F20 log rows

    func testLogRows() async throws {
        try await newWorkspace()
        await plug("Keys", output: false)
        let log = wc.logWindow
        _ = log.window
        XCTAssertEqual(log.midiInputCheck.state, .off, "off until asked, as the OSC ticks")
        await receive([0x90, 61, 10])
        await log.refresh()
        XCTAssertFalse(log.rows.contains { $0.kind == "midi_in" }, "no row while the tick is off")
        log.midiInputCheck.performClick(nil)
        await soon("recording") { WorkspaceSwitch.logMidiIn.isOn(in: self.store.model) == true }
        await receive([0x90, 61, 10])
        await receive([0xF0, 0x7F, 127, 0x02, 0x01, 0x01, 0xF7])
        await soon("rows came") {
            await log.refresh()
            return log.rows.filter { $0.kind == "midi_in" }.count >= 2
        }
        XCTAssertTrue(log.rows.filter { $0.kind == "midi_in" }.allSatisfy { !$0.time.isEmpty && !$0.message.isEmpty })
    }

    // MARK: F21 save and load

    func testSaveAndLoad() async throws {
        try await newWorkspace()
        let cue = try await midiCue(to: "Synth")
        await show(cue, tab: "triggers")
        trigger.check.performClick(nil)
        try type("<20", in: trigger.byte2Field)
        await soon("trigger kept") { self.store.model?.cue(cue)?.raw["triggers"]?["midi"]?["byte2"] == .string("<20") }
        let sc = await settings(.midiControls)
        sc.midiControlsPane.mscCheck.performClick(nil)
        choose(sc.midiControlsPane.channelPopup, String(format: loc("settings.midiControls.channelN"), 9))
        await soon("controls kept") { sc.midiControlsPane.controls.channel == 9 && sc.midiControlsPane.controls.msc }
        sc.close()
        let path = engine.folder.appendingPathComponent("midi-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        // The device is gone on reopening: the patch keeps it by name and shows why.
        guard case .success = await engine.request(.midiUnplug(name: "Synth")) else { return XCTFail("unplug") }
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        try await windowUp()
        await soon("the cue is broken naming the device") { self.brokenTip(cue)?.contains("Synth") == true }
        await show(cue, tab: "triggers")
        XCTAssertEqual(trigger.check.state, .on)
        XCTAssertEqual(trigger.byte2Field.stringValue, "<20")
        let again = await settings(.midiControls)
        XCTAssertEqual(
            again.midiControlsPane.channelPopup.titleOfSelectedItem,
            String(format: loc("settings.midiControls.channelN"), 9))
        XCTAssertEqual(again.midiControlsPane.mscCheck.state, .on)
        again.show(page: .midi)
        again.midiPane.render()
        XCTAssertEqual(
            again.midiPane.devicePopups.first?.titleOfSelectedItem,
            String(format: loc("settings.midi.notConnected"), "Synth"))
        XCTAssertEqual(again.midiPane.missingMarks.first?.isHidden, false)
    }
}

extension MidiTests {
    /// A key in `window` as the app's key monitor gets it, then the window; true: the app took it (Space: GO).
    @discardableResult
    private func monitored(
        _ chars: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags = [], in window: NSWindow
    ) throws -> Bool {
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
        guard let passed = app.handleKeyDown(event) else { return true }
        window.sendEvent(passed)
        return false
    }

    private func put(_ text: String, in field: NSTextField, _ window: NSWindow) throws {
        XCTAssertTrue(window.makeFirstResponder(field))
        let editor = try XCTUnwrap(window.firstResponder as? NSTextView)
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
    }

    /// Settings > MIDI Controls: Esc drops a typed GO note, and leaving the box afterwards stores nothing.
    func testEscInAMidiControlsBoxKeepsTheStoredNote() async throws {
        try await newWorkspace()
        let sc = await settings(.midiControls)
        let window = try XCTUnwrap(sc.window)
        let pane = sc.midiControlsPane
        pane.musicalCheck.performClick(nil)
        await soon("on") { pane.controls.musical }
        choose(try XCTUnwrap(pane.commandPopups[.go]), loc("midi.command.note_on"))
        await soon("row on") { pane.byte1Fields[.go]?.isEnabled == true }
        let field = try XCTUnwrap(pane.byte1Fields[.go])
        try type("60", in: field, window: window)
        await soon("60") { pane.controls.controls[.go]?.byte1.text == "60" }
        try put("99", in: field, window)
        app.keyWindow = { window }
        try monitored("\u{1B}", 53, in: window)
        window.makeFirstResponder(nil)
        try await play(0)
        XCTAssertEqual(pane.controls.controls[.go]?.byte1.text, "60")
        XCTAssertEqual(field.stringValue, "60")
    }

    /// Shift-Return and Option-Return in the SysEx box make a new line there and Space types; plain Return ends
    /// the typing, so the next Space is one GO.
    func testShiftAndOptionReturnKeepTheCaretInTheSysexBox() async throws {
        try await newWorkspace()
        let window = try XCTUnwrap(wc.window)
        app.isTextEditing = { (window.firstResponder as? NSText)?.isEditable == true }
        await plug("Desk")
        let id = try await add(.midi)
        _ = try await add(.memo)
        await show(id, tab: "midi")
        choose(panel.typePopup, loc("inspector.midi.type.sysex"))
        await soon("sysex shown") { !self.panel.sysexField.isHiddenOrHasHiddenAncestor }
        let list = try XCTUnwrap(wc.cueList.listID)
        await soon("playhead") { self.store.engineHeads[list] == id }
        for (name, flags) in [("Shift", NSEvent.ModifierFlags.shift), ("Option", .option)] {
            try put("43 10", in: panel.sysexField, window)
            (window.firstResponder as? NSTextView)?.moveToEndOfDocument(nil)
            try monitored("\r", 36, flags, in: window)
            let editor = try XCTUnwrap(window.firstResponder as? NSTextView, "\(name)-Return keeps the caret")
            XCTAssertEqual(editor.string, "43 10\n", "\(name)-Return makes a new line")
            XCTAssertFalse(try monitored(" ", 49, in: window), "\(name)-Return: Space types, no GO")
            window.makeFirstResponder(nil)
        }
        XCTAssertEqual(store.engineHeads[list], id, "no GO so far")
        try put("43 10", in: panel.sysexField, window)
        try monitored("\r", 36, in: window)
        XCTAssertFalse(window.firstResponder is NSText, "Return gave the keys back")
        await soon("stored") { self.store.model?.cue(id)?.raw["kind"]?["sysex"] == .string("43 10") }
        XCTAssertTrue(try monitored(" ", 49, in: window), "Space is GO")
        await soon("one GO") { self.store.engineHeads[list] != id }
    }
}
