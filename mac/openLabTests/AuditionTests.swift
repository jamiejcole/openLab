// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// Audition (PB-09) in the app, on the real engine: the operator's action on the window, then what the window
/// shows and what each device plays. One test per flow of #692, on the `Audition` test show, whose second
/// patch, Headphones, plays on the second virtual device. Flow 14 (a decoder crash) is the engine's alone, and
/// is tested there.
@MainActor
final class AuditionTests: XCTestCase {
    private var app: AppController!
    private var engine: TestEngine!
    private var wire: WireTap!
    private var doc: ModelID = "none"
    private var typing = false
    /// The menu bar last made: an item loses its menu once nothing holds the bar.
    private var menuBar: NSMenu?
    private var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    private var store: WorkspaceStore { wc.store }

    private nonisolated static func id(_ n: Int) -> ModelID {
        ModelID("00000000-0000-0000-0000-" + String(format: "%012d", n))
    }
    private let house = AuditionTests.id(1)
    private let phones = AuditionTests.id(2)
    private let rain = AuditionTests.id(201)
    private let thunder = AuditionTests.id(202)
    private let door = AuditionTests.id(203)
    private let radio = AuditionTests.id(204)
    private let stopRain = AuditionTests.id(205)
    private let fadeRain = AuditionTests.id(206)
    private let startRain = AuditionTests.id(207)
    private let announcement = AuditionTests.id(208)
    private let walkIn = AuditionTests.id(209)
    private let overture = AuditionTests.id(210)
    private let interval = AuditionTests.id(211)
    private let storm = AuditionTests.id(212)

    override func setUp() async throws {
        // Pictures need the stage host, which only their flow starts.
        engine = try await TestEngine.start(displays: name.contains("Flow13") ? "V1:1920x1080" : nil, osc: true)
        wire = WireTap()
        let url = engine.infoURL
        let session = EngineSession(transport: wire, infoProvider: { EngineConnectionInfo.load(from: url) })
        app = AppController(session: session, scheduler: ManualScheduler())
        app.alerts = ScriptedAlerts()
        app.keyWindow = { [unowned self] in app.windows[doc]?.window }
        app.isTextEditing = { [unowned self] in typing }
        app.beep = {}
        session.start()
        await assertEventually { session.appClient.state == .connected }
    }

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        menuBar = nil
        wire = nil
        engine?.stopInBackground()
    }

    // MARK: Doing what the operator does

    /// Opens the show with its files made; the second device is plugged in and Headphones plays on it.
    private func open(headphones: Bool = true) async throws {
        guard case .success = await engine.request(.restoreDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("plug in the second device")
        }
        try await engine.advance(seconds: 2)
        let source = try XCTUnwrap(TestEngine.testShows?.appendingPathComponent("Audition"))
        let folder = engine.folder.appendingPathComponent("Show-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: source, to: folder)
        let media = folder.appendingPathComponent("media", isDirectory: true)
        try FileManager.default.createDirectory(at: media, withIntermediateDirectories: true)
        for (name, seconds) in [("a", 30.0), ("b", 0.5), ("c", 0.5), ("d", 30.0)] {
            try writeWAV(media.appendingPathComponent("\(name).wav"), seconds: seconds)
        }
        try await openFile(folder.appendingPathComponent("Audition.openlab"))
        if headphones {
            let mapping = PatchMapping(device: TestEngine.deviceNames[1], channels: [0, 1])
            guard case .success = await store.setPatchMapping(phones, mapping) else { return XCTFail("map") }
        }
        try await play(1)
    }

    private func openFile(_ url: URL) async throws {
        let before = Set(app.windows.keys)
        await app.openWorkspace(url: url)
        await assertEventually("the window came") { self.app.windows.keys.contains { !before.contains($0) } }
        doc = try XCTUnwrap(app.windows.keys.first { !before.contains($0) })
        await assertEventually("the window shows the workspace") {
            self.store.model != nil && self.wc.cueList.listID != nil
        }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1300, height: 860), display: false)
        wc.window?.layoutIfNeeded()
    }

    private func play(_ seconds: Double) async throws {
        try await engine.advance(seconds: seconds)
        _ = await store.client.send { .request(id: $0, .listPatchMappings) }
    }

    private func soon(
        _ message: String = "never became true", line: UInt = #line, _ condition: @MainActor () async -> Bool
    ) async {
        let ok = await eventually {
            try? await self.play(0)
            return await condition()
        }
        XCTAssertTrue(ok, message, line: line)
    }

    /// `soon`, with device time running.
    private func inTime(
        _ message: String = "never became true", line: UInt = #line, _ condition: @MainActor () async -> Bool
    ) async {
        let ok = await eventually {
            try? await self.play(0.02)
            return await condition()
        }
        XCTAssertTrue(ok, message, line: line)
    }

    private func press(
        _ chars: String, _ flags: NSEvent.ModifierFlags = [], code: UInt16 = 0, line: UInt = #line
    ) throws {
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
        let passed = app.handleKeyDown(event)
        if code != 53 { XCTAssertNil(passed, "the key is taken", line: line) }
        let up = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyUp, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
        app.handleKeyUp(up)
    }

    private func auditionGo(line: UInt = #line) throws { try press(" ", [.option], code: 49, line: line) }
    private func auditionPreview(line: UInt = #line) throws { try press("v", [.option], code: 9, line: line) }
    private func escape() throws { try press("\u{1B}", code: 53) }

    /// Clicks `cue`'s row: it is selected and stands by.
    private func click(_ cue: ModelID, line: UInt = #line) async {
        wc.cueList.selectAsUser([cue])
        await soon("standing by", line: line) { self.playhead == cue }
    }

    private func settings(_ page: SettingsPage) async -> WorkspaceSettingsWindowController {
        await wc.showSettings(page: page).value
        let sc = wc.settingsWindow
        addTeardownBlock { @MainActor in sc.close() }
        sc.window?.layoutIfNeeded()
        return sc
    }

    /// Picks `value` in `row`'s pop-up on the Audition page.
    private func choose(_ row: AuditionRow, _ value: AuditionValue, line: UInt = #line) async throws {
        let pane = await settings(.audition).auditionPane
        pane.render()
        let popup = try XCTUnwrap(pane.popups[row], line: line)
        let at = try XCTUnwrap(
            popup.itemArray.firstIndex { $0.representedObject as? AuditionValue == value }, "offered", line: line)
        popup.selectItem(at: at)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target), line: line)
        await soon("the workspace holds it", line: line) { self.store.model?.audition[row] == value }
    }

    private func tools() throws -> (delegate: AppDelegate, items: [NSMenuItem]) {
        let delegate = AppDelegate()
        delegate.appController = app
        let bar = MainMenu.make().bar
        menuBar = bar
        let menu = try XCTUnwrap(bar.items.compactMap(\.submenu).first { $0.title == loc("menu.tools") })
        return (delegate, menu.items)
    }

    /// Tools > Always Audition.
    private func alwaysAudition(_ on: Bool, line: UInt = #line) async throws {
        let (delegate, items) = try tools()
        let item = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.toggleAlwaysAudition(_:)) })
        XCTAssertTrue(delegate.validateMenuItem(item), line: line)
        XCTAssertEqual(item.state, on ? .off : .on, line: line)
        delegate.toggleAlwaysAudition(item)
        XCTAssertTrue(delegate.validateMenuItem(item), line: line)
        XCTAssertEqual(item.state, on ? .on : .off, "the check mark", line: line)
        await soon("the engine holds it", line: line) { self.store.document?.alwaysAudition == on }
    }

    // MARK: What the window shows and the devices play

    private var playhead: ModelID? { wc.cueList.listID.flatMap { store.playheads[$0] } }

    private func cell(_ id: ModelID) -> CueCell? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard row >= 0, col >= 0 else { return nil }
        return ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell
    }

    /// The drawing and the words of the row's state mark; nil with none.
    private func mark(_ id: ModelID) -> (icon: Icon?, words: String?)? {
        guard let cell = cell(id), !cell.images[1].isHidden else { return nil }
        return (cell.drawnMark(1)?.icon, cell.images[1].accessibilityLabel())
    }

    /// The mark beside the number, as `mark`.
    private func beside(_ id: ModelID) -> (icon: Icon?, words: String?)? {
        guard let cell = cell(id), !cell.images[2].isHidden else { return nil }
        return (cell.drawnMark(2)?.icon, cell.images[2].accessibilityLabel())
    }

    private func auditions(_ id: ModelID) -> Bool { mark(id)?.icon == .audition }
    private func plays(_ id: ModelID) -> Bool { mark(id)?.icon == .stateRunning }

    /// The loudest each patch's outputs get over the next quarter of a second.
    private func heard() async throws -> (house: Float, phones: Float) {
        try await play(0.1)
        wire.resetDevicePeaks()
        for _ in 0..<5 { try await play(0.05) }
        return (wire.devicePeaks[house]?.max() ?? 0, wire.devicePeaks[phones]?.max() ?? 0)
    }

    private func notices(_ code: String) -> [WireWarning] {
        store.runtimeWarnings.filter { $0.json["code"]?.stringValue == code }
    }

    private func assertOnlyInHeadphones(_ message: String = "", line: UInt = #line) async throws {
        let now = try await heard()
        XCTAssertEqual(now.house, 0, "silent in the house \(message)", line: line)
        XCTAssertGreaterThan(now.phones, 0.05, "heard in the headphones \(message)", line: line)
    }

    // MARK: The flows

    /// 1. A new workspace's Audition page: six rows with their first choices, each Edit grey until a patch or
    /// stage is chosen.
    func testFlow1FirstLookAtTheAuditionPageShowsSixRowsAndEditIsGreyUntilAPatchIsChosen() async throws {
        guard case .success(let made) = await app.session.newWorkspace() else { return XCTFail("new") }
        await assertEventually { self.app.windows[made]?.store.model != nil }
        doc = made
        let sc = await settings(.audition)
        XCTAssertEqual(sc.shownPage, .audition)
        let pane = sc.auditionPane
        pane.render()
        XCTAssertEqual(pane.popups.count, 6)
        let first: [AuditionRow: String] = [
            .audio: "settings.audition.own.patch", .video: "settings.audition.window",
            .midi: "settings.audition.none", .timecode: "settings.audition.none",
            .network: "settings.audition.none", .patchCues: "settings.audition.patchCues.none",
        ]
        for row in AuditionRow.allCases {
            let popup = try XCTUnwrap(pane.popups[row])
            XCTAssertFalse(popup.isHiddenOrHasHiddenAncestor, "\(row)")
            XCTAssertEqual(popup.titleOfSelectedItem, first[row].map(loc), "\(row)")
        }
        XCTAssertEqual(Set(pane.editButtons.keys), Set(AuditionRow.allCases).subtracting([.patchCues]))
        XCTAssertTrue(pane.editButtons.values.allSatisfy { !$0.isEnabled }, "every Edit is grey")

        let patch = try XCTUnwrap(store.model?.patches.first?.id)
        try await choose(.audio, .patch(patch))
        await soon("its Edit is on") { pane.editButtons[.audio]?.isEnabled == true }
        XCTAssertEqual(pane.editButtons[.timecode]?.isEnabled, false, "the other rows' stay grey")
        sc.presentsEditors = false
        pane.editButtons[.audio]?.performClick(nil)
        XCTAssertNotNil(sc.patchEditors[patch], "Edit opens the patch's editor")
        try await choose(.audio, AuditionValue.none)
        await soon("grey again") { pane.editButtons[.audio]?.isEnabled == false }
    }

    /// 2. Audio on a headphone patch, Audition GO on a sequence of three: each is heard only there, each row
    /// shows the audition mark in turn, and the playhead has moved past the sequence.
    func testFlow2AuditionGoPlaysASequenceOnlyInTheHeadphonesAndMovesThePlayheadPastIt() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(thunder)
        try auditionGo()
        await inTime("the first row's mark") { self.auditions(self.thunder) }
        XCTAssertEqual(mark(thunder)?.words, loc("cue.auditioning"))
        XCTAssertFalse(plays(thunder), "never the running mark")
        XCTAssertEqual(playhead, stopRain, "past the sequence")
        try await assertOnlyInHeadphones()
        await inTime("the second row's mark") { self.auditions(self.door) }
        await inTime("the third row's mark") { self.auditions(self.radio) }
        await soon("the first two have ended") { self.mark(self.thunder) == nil && self.mark(self.door) == nil }
        try await assertOnlyInHeadphones()
    }

    /// 3. A cue looping in the house, Audition GO on another: the house plays on, and Pause All pauses both.
    func testFlow3BesideTheShowTheHousePlaysOnAndPauseAllPausesBoth() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(rain)
        try press(" ", code: 49)
        await inTime { self.plays(self.rain) }
        let before = try await heard()
        XCTAssertGreaterThan(before.house, 0.05)
        XCTAssertEqual(before.phones, 0)
        await click(radio)
        try auditionGo()
        await inTime { self.auditions(self.radio) }
        let both = try await heard()
        XCTAssertEqual(both.house, before.house, accuracy: 0.001, "the house is as it was")
        XCTAssertGreaterThan(both.phones, 0.05)
        XCTAssertTrue(plays(rain))
        try press("[", code: 33)
        await soon("both paused") {
            self.store.cueStates[self.rain]?.state == .paused && self.store.cueStates[self.radio]?.state == .paused
        }
        XCTAssertEqual(mark(rain)?.words, loc("cue.state.paused"))
        XCTAssertTrue(auditions(radio), "the audition's mark stays where it was")
        XCTAssertEqual(cell(rain)?.images[2].isHidden, true)
        XCTAssertEqual(beside(radio)?.icon, .statePaused, "and paused stands beside it")
        XCTAssertEqual(beside(radio)?.words, loc("cue.audition.paused"))
    }

    /// 4. Audition Preview (Option-V) of a cue with a pre-wait and an auto-continue: heard at once on the
    /// audition patch, nothing after it, and the playhead stays.
    func testFlow4AuditionPreviewSoundsAtOnceInTheHeadphonesAndMovesNothing() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(storm)
        try auditionPreview()
        await soon("the preview's mark") { self.cell(self.storm)?.images[2].isHidden == false }
        XCTAssertEqual(cell(storm)?.images[2].accessibilityIdentifier(), "cue-audition")
        XCTAssertEqual(cell(storm)?.images[2].accessibilityLabel(), loc("cue.audition.previewing"))
        try await assertOnlyInHeadphones("with no pre-wait")
        XCTAssertEqual(playhead, storm)
        XCTAssertEqual(store.auditioning, [storm], "no next cue")
    }

    /// 5. GO on a cue that auditions, playing and then paused: the audition ends, the cue plays from its start
    /// in the house and its mark is the running one.
    func testFlow5GoOnAnAuditioningCuePlaysItFromItsStartInTheHouse() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        for paused in [false, true] {
            await click(radio)
            try auditionGo()
            await inTime { self.auditions(self.radio) }
            try await play(2)
            if paused {
                try press("[", code: 33)
                await soon { self.store.cueStates[self.radio]?.state == .paused }
            }
            await click(radio)
            try press(" ", code: 49)
            await inTime("the running mark (paused \(paused))") { self.plays(self.radio) }
            let now = try await heard()
            XCTAssertGreaterThan(now.house, 0.05)
            XCTAssertEqual(now.phones, 0)
            XCTAssertLessThan(store.progress[radio]?.elapsed ?? 99, 1.5, "from its start")
            _ = await store.transport(.hardStopAll)
            await inTime { self.mark(self.radio) == nil }
        }
    }

    /// 6. A cue playing in the house; a Stop, a Fade and a Start aimed at it and a cue that ducks are
    /// auditioned: the house does not change, and Warnings says why on the cue.
    func testFlow6AuditionedControlCuesLeaveACueOfTheShowAloneWithANotice() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(rain)
        try press(" ", code: 49)
        await inTime { self.plays(self.rain) }
        let before = try await heard()
        for control in [stopRain, fadeRain, startRain, announcement] {
            let told = notices("audition_in_show").count
            await click(control)
            try auditionGo()
            try await play(0.5)
            let now = try await heard()
            XCTAssertEqual(now.house, before.house, accuracy: 0.001, "\(control)")
            XCTAssertTrue(plays(rain), "\(control)")
            if control != announcement {
                await soon("a notice (\(control))") { self.notices("audition_in_show").count > told }
            }
        }
        let row = try XCTUnwrap(
            WarningRows.make(store: store).first { $0.detail.contains(loc("warning.notice.audition_in_show")) })
        XCTAssertEqual(row.cue, rain)
        XCTAssertFalse(row.broken)
    }

    /// 7. A playlist group auditions: its children play in turn on the audition patch. One child auditioned
    /// while the group runs in the show does not move the group on.
    func testFlow7APlaylistAuditionsInTurnAndAnAuditionedChildDoesNotAdvanceTheShowsGroup() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(walkIn)
        try auditionGo()
        await inTime { self.auditions(self.walkIn) }
        wc.cueList.setAllGroups(open: true)
        await inTime("the first child") { self.auditions(self.overture) }
        try await assertOnlyInHeadphones()
        await inTime("then the second") { self.auditions(self.interval) }
        try await assertOnlyInHeadphones()
        _ = await store.transport(.hardStopAll)
        await inTime { self.store.auditioning.isEmpty }

        await click(walkIn)
        try press(" ", code: 49)
        await inTime("the show's group is on its second child") { self.plays(self.interval) }
        wc.cueList.selectAsUser([overture])
        try auditionPreview()
        await inTime { self.store.auditioning.contains(self.overture) }
        await inTime("the child's audition is over") { !self.store.auditioning.contains(self.overture) }
        try await play(0.5)
        XCTAssertTrue(plays(interval), "the group stands where it was")
        XCTAssertTrue(plays(walkIn))
    }

    /// 8. The audition patch's device is unplugged: Audition GO is silent in the house, the notice names the
    /// patch, the row is not broken. Unplugged while auditioning, only the audition stops.
    func testFlow8WithItsOutputGoneAnAuditionIsSkippedWithANoticeNamingThePatch() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(rain)
        try press(" ", code: 49)
        await inTime { self.plays(self.rain) }
        await click(radio)
        try auditionGo()
        await inTime { self.auditions(self.radio) }
        guard case .success = await engine.request(.loseDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("unplug")
        }
        await inTime("only the audition stopped") { self.store.auditioning.isEmpty }
        XCTAssertTrue(plays(rain), "the show plays on")
        XCTAssertNil(mark(radio), "not broken, not paused")
        let failed = notices("audition_failed")
        XCTAssertFalse(failed.isEmpty)
        try await play(2)

        let before = try await heard()
        await click(radio)
        try auditionGo()
        await inTime("a notice") { !self.notices("audition_output_unusable").isEmpty }
        let now = try await heard()
        XCTAssertEqual(now.house, before.house, accuracy: 0.001, "nothing of it in the house")
        XCTAssertNil(mark(radio), "the row is not broken")
        let row = try XCTUnwrap(
            WarningRows.make(store: store).first { $0.cue == radio && $0.detail.contains("Headphones") })
        XCTAssertFalse(row.broken)
    }

    /// 9. The audition patch is deleted: Audio reads no output and an audition is silent; Undo brings both back.
    func testFlow9DeletingTheAuditionPatchReadsNoOutputAndUndoRestoresBoth() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        let pane = await settings(.audition).auditionPane
        let remove = Command(.object(["type": .string("remove_patch"), "id": .string(phones.raw)]))
        guard case .success = await store.send(command: remove) else { return XCTFail("remove") }
        await soon { pane.popups[.audio]?.titleOfSelectedItem == loc("settings.audition.none") }
        XCTAssertEqual(pane.editButtons[.audio]?.isEnabled, false)
        await click(radio)
        try auditionGo()
        await inTime("it runs") { self.auditions(self.radio) }
        let now = try await heard()
        XCTAssertEqual(now.house, 0)
        _ = await store.transport(.hardStopAll)
        guard case .success = await store.undo() else { return XCTFail("undo") }
        await soon { pane.popups[.audio]?.titleOfSelectedItem == "Headphones" }
        XCTAssertEqual(store.model?.patches.count, 2)
    }

    /// 10. Audio, MIDI and network on no output: an auditioned sequence runs its times, the house is silent and
    /// nothing is sent.
    func testFlow10WithNoOutputsAnAuditionRunsItsTimesAndSendsNothing() async throws {
        try await open()
        guard case .success = await engine.request(.midiPlug(name: "Desk Out", output: true)) else {
            return XCTFail("plug")
        }
        await soon { self.store.midiDevices?.outputs.contains("Desk Out") == true }
        let sc = await settings(.midi)
        sc.midiPane.addButton.performClick(nil)
        await soon { self.store.model?.midiPatches.count == 1 }
        for row in [AuditionRow.audio, .midi, .network] { try await choose(row, AuditionValue.none) }
        let made = await wc.editor.add(.midi, after: [rain])
        let midi = try XCTUnwrap(made)
        await soon { self.wc.cueList.node(midi) != nil }
        guard case .success = await store.send(command: .setProperty(midi, .continueMode("auto_continue"))) else {
            return XCTFail("continue")
        }
        _ = await engine.request(.midiSent)
        await click(midi)
        try auditionGo()
        await inTime("the sequence goes on past the MIDI cue") { self.auditions(self.thunder) }
        let now = try await heard()
        XCTAssertEqual(now.house, 0)
        await inTime("on its own times") { self.auditions(self.radio) }
        guard case .success(let ok) = await engine.request(.midiSent), case .midiSent(let sent)? = ok.data else {
            return XCTFail("midi_sent")
        }
        XCTAssertTrue(sent.isEmpty, "nothing went to the desk")
    }

    /// 11. A cue auditioning in the headphones stays there when its own patch is mapped again and it is sought.
    func testFlow11AnAuditionStaysInTheHeadphonesWhenItsOwnPatchMovesAndItIsSought() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(radio)
        try auditionGo()
        await inTime { self.auditions(self.radio) }
        let swapped = PatchMapping(device: TestEngine.deviceNames[0], channels: [1, 0])
        guard case .success = await store.setPatchMapping(house, swapped) else { return XCTFail("map") }
        try await play(0.5)
        try await assertOnlyInHeadphones("after its patch was mapped again")
        guard case .success = await store.transport(.seek(cue: radio, position: 12)) else { return XCTFail("seek") }
        try await play(0.5)
        try await assertOnlyInHeadphones("after a seek")
        XCTAssertTrue(auditions(radio))
    }

    /// 12. Away from the theatre: a cue broken only because its patch plays nowhere here auditions on the
    /// audition patch, and its row shows broken again afterwards.
    func testFlow12ACueBrokenOnlyByItsPatchsDeviceAuditionsAndShowsBrokenAgain() async throws {
        try await open()
        guard case .success = await store.setPatchMapping(house, nil) else { return XCTFail("unmap") }
        await soon("broken") { self.mark(self.radio)?.icon == .stateBroken }
        try await choose(.audio, .patch(phones))
        await click(radio)
        try auditionGo()
        await inTime { self.auditions(self.radio) }
        let now = try await heard()
        XCTAssertGreaterThan(now.phones, 0.05)
        _ = await store.transport(.hardStopAll)
        await inTime("broken again") { self.mark(self.radio)?.icon == .stateBroken }
    }

    /// 15. Always audition from the Tools menu: the GO button is blue and the footer says so and where sound
    /// goes, whole in the least window too. GO and Preview audition; a cue's hotkey, MIDI GO and OSC /go play
    /// in the house. Off again when the show is opened.
    func testFlow15AlwaysAuditionTurnsGoBlueAndAuditionsGoAndPreviewButNotHotkeysMidiOrOsc() async throws {
        try await open()
        XCTAssertFalse(store.alwaysAudition)
        try await alwaysAudition(true)
        XCTAssertTrue(wc.masthead.alwaysAudition)
        wc.masthead.layoutSubtreeIfNeeded()
        XCTAssertEqual(wc.masthead.goButton.layer?.backgroundColor, MastheadView.auditionFill.cgColor, "blue")
        XCTAssertEqual(wc.masthead.goButton.attributedTitle.string, loc("masthead.go.try"), "and its word changes")
        let label = wc.footer.auditionLabel
        XCTAssertFalse(label.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(
            label.stringValue, String(format: loc("footer.audition"), loc("footer.audition.showOutputs")))
        try await choose(.audio, .patch(phones))
        await soon { label.stringValue == String(format: loc("footer.audition"), "Headphones") }
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        window.layoutIfNeeded()
        XCTAssertGreaterThanOrEqual(
            label.frame.width + 0.5, label.intrinsicContentSize.width, "whole in the least window")
        XCTAssertTrue(wc.footer.bounds.contains(wc.footer.convert(label.bounds, from: label)))
        XCTAssertTrue(
            WarningRows.make(store: store).contains { $0.title == loc("warning.notice.always_audition") })

        // The GO button, and Space.
        await click(radio)
        wc.masthead.goButton.performClick(nil)
        await inTime("the button auditions") { self.auditions(self.radio) }
        try await assertOnlyInHeadphones()
        _ = await store.transport(.hardStopAll)
        await inTime { self.store.auditioning.isEmpty }
        await click(radio)
        try press(" ", code: 49)
        await inTime("Space auditions") { self.auditions(self.radio) }
        _ = await store.transport(.hardStopAll)
        await inTime { self.store.auditioning.isEmpty }
        // V, the ordinary preview key.
        await click(rain)
        try press("v", code: 9)
        await inTime("V auditions") { self.store.auditioning.contains(self.rain) }
        _ = await store.transport(.hardStopAll)
        await inTime { self.store.auditioning.isEmpty }

        // The cue's hotkey.
        try press("k", code: 40)
        await inTime("the hotkey plays in the show") { self.plays(self.radio) }
        XCTAssertTrue(store.auditioning.isEmpty)
        _ = await store.transport(.hardStopAll)
        await inTime { self.mark(self.radio) == nil }
        // OSC /go.
        let port = try await store.listenOnOwnOscPort()
        let remote = try XCTUnwrap(OscTcpClient(port: port))
        await click(radio)
        remote.send("/go")
        await inTime("OSC plays in the show") { self.plays(self.radio) }
        _ = await store.transport(.hardStopAll)
        await inTime { self.mark(self.radio) == nil }
        // MIDI GO.
        var midi = MidiControlsSpec(json: store.model?.settings["midi_controls"])
        midi.musical = true
        midi.controls[.go] = MidiControlSpec(command: .noteOn, byte1: .value(60), byte2: .any)
        guard case .success = await store.send(command: .setMidiControls(midi)),
            case .success = await engine.request(.midiPlug(name: "Keys", output: false))
        else { return XCTFail("MIDI") }
        await click(radio)
        await soon("the engine took the note") {
            if case .success = await self.engine.request(.midiPlay(device: "Keys", bytes: [0x90, 60, 100])) {
                return true
            }
            return false
        }
        await inTime("MIDI plays in the show") { self.plays(self.radio) }
        XCTAssertTrue(store.auditioning.isEmpty)
        _ = await store.transport(.hardStopAll)
        await inTime { self.mark(self.radio) == nil }

        // Save, close, open again: off.
        let path = engine.folder.appendingPathComponent("again-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        await assertEventually { self.app.windows.isEmpty }
        try await openFile(URL(fileURLWithPath: path))
        XCTAssertFalse(store.alwaysAudition)
        XCTAssertFalse(wc.masthead.alwaysAudition)
        XCTAssertEqual(wc.masthead.goButton.attributedTitle.string, loc("masthead.go"))
        XCTAssertTrue(wc.footer.auditionLabel.isHidden)
        XCTAssertFalse(wc.footer.countLabel.isHidden)
        XCTAssertEqual(store.model?.audition[.audio], .patch(phones), "the page's choice is the show's")
    }

    /// 16. The Keyboard, OSC and MIDI pages have both audition rows: each set and used auditions, in Show Mode
    /// too, and a key another action has is refused with its reason.
    func testFlow16AuditionRowsOfTheKeyboardOscAndMidiPagesAuditionInShowModeToo() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        let sc = await settings(.keys)
        func record(_ chars: String, _ code: UInt16, into key: WorkspaceKey) throws {
            sc.keyCaptureButtons[key]?.performClick(nil)
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                    characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
            try XCTUnwrap(sc.keyFields[key]).keyDown(with: event)
        }
        try record("v", 9, into: .auditionGo)
        await soon("refused") { sc.keyReasons[.auditionGo]?.isHidden == false }
        XCTAssertEqual(
            sc.keyReasons[.auditionGo]?.stringValue,
            String(format: loc("settings.keys.refused.action"), loc("menu.transport.previewSelected")))
        XCTAssertEqual(store.model?.hotkey(.auditionGo), KeyChord(" ", [.option]).hotkeyJSON)
        try record("k", 40, into: .auditionPreview)
        await soon("a cue's key too") { sc.keyReasons[.auditionPreview]?.isHidden == false }
        try record("g", 5, into: .auditionGo)
        try record("h", 4, into: .auditionPreview)
        await soon("taken") {
            self.store.model?.hotkey(.auditionGo)?["key"]?.stringValue == "g"
                && self.store.model?.hotkey(.auditionPreview)?["key"]?.stringValue == "h"
        }
        for (action, address) in [(OscControlAction.auditionGo, "/try/go"), (.auditionPreview, "/try/preview")] {
            XCTAssertNotNil(sc.oscControlFields[action], "\(action) has an OSC row")
            let taken = await sc.model.setOscControl(action, address)
            XCTAssertTrue(taken)
        }
        let popup = try XCTUnwrap(sc.midiControlsPane.commandPopups[.auditionGo], "a MIDI row")
        XCTAssertNotNil(sc.midiControlsPane.commandPopups[.auditionPreview])
        popup.selectItem(at: (MidiSettingsPane.controlCommands.firstIndex(of: .noteOn) ?? 0) + 1)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
        await soon {
            MidiControlsSpec(json: self.store.model?.settings["midi_controls"]).controls[.auditionGo] != nil
        }
        sc.midiControlsPane.musicalCheck.performClick(nil)
        await soon("voice messages are listened to") {
            MidiControlsSpec(json: self.store.model?.settings["midi_controls"]).musical
        }
        guard case .success = await engine.request(.midiPlug(name: "Keys", output: false)) else {
            return XCTFail("plug")
        }
        let port = try await store.listenOnOwnOscPort()
        let remote = try XCTUnwrap(OscTcpClient(port: port))
        sc.close()

        for show in [false, true] {
            await wc.requestShowMode(show)
            await soon { self.wc.isShowMode == show }
            func used(_ what: String, _ use: () async throws -> Void) async throws {
                await click(radio)
                try await use()
                await inTime("\(what) (Show Mode \(show))") { self.store.auditioning.contains(self.radio) }
                try await assertOnlyInHeadphones(what)
                _ = await store.transport(.hardStopAll)
                await inTime { self.store.auditioning.isEmpty }
            }
            try await used("GO's key") { try self.press("g", code: 5) }
            try await used("Preview's key") { try self.press("h", code: 4) }
            try await used("OSC GO") { remote.send("/try/go") }
            try await used("OSC Preview") { remote.send("/try/preview") }
            try await used("MIDI GO") {
                await self.soon("the note") {
                    if case .success = await self.engine.request(.midiPlay(device: "Keys", bytes: [0x90, 0, 100])) {
                        return true
                    }
                    return false
                }
            }
        }
    }

    /// 17. A show cue and an audition playing: Esc fades both, Esc again cuts both, and always audition stays on.
    func testFlow17PanicFadesAndCutsShowAndAuditionTogetherAndAlwaysAuditionStaysOn() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(rain)
        try press(" ", code: 49)
        await inTime { self.plays(self.rain) }
        try await alwaysAudition(true)
        await click(radio)
        try press(" ", code: 49)
        await inTime { self.auditions(self.radio) }
        try escape()
        await soon("both on their way out") {
            self.store.cueStates[self.rain]?.state == .stopping && self.store.cueStates[self.radio]?.state == .stopping
        }
        XCTAssertTrue(auditions(radio), "the audition's mark stays where it was")
        XCTAssertEqual(cell(radio)?.showsDots, true)
        XCTAssertEqual(cell(radio)?.dotsSlot, 2, "the dots beside it")
        XCTAssertEqual(cell(rain)?.dotsSlot, 1)
        try escape()
        await inTime("both cut") { self.mark(self.rain) == nil && self.mark(self.radio) == nil }
        let now = try await heard()
        XCTAssertEqual(now.house, 0)
        XCTAssertEqual(now.phones, 0)
        XCTAssertTrue(store.alwaysAudition)
        XCTAssertEqual(store.document?.alwaysAudition, true)
        XCTAssertFalse(wc.footer.auditionLabel.isHidden)
    }

    // MARK: Around the flows

    /// 13. In a new show a cue with a picture auditions in a window, not on its stage: the engine says that
    /// stage's audition window is open. The Audition page's button opens it again once it is closed.
    func testFlow13AVideoCueAuditionsInAWindowAndTheAuditionPagesButtonOpensItAgain() async throws {
        guard case .success(let made) = await app.session.newWorkspace() else { return XCTFail("new") }
        await assertEventually { self.app.windows[made]?.store.model != nil }
        doc = made
        // A Text cue's picture needs no file.
        let added = await wc.editor.add(.text)
        let picture = try XCTUnwrap(added)
        await soon { self.wc.cueList.node(picture) != nil && self.store.problems[picture] == nil }
        let stage = try XCTUnwrap(store.model?.stages.first?.id)
        func shown() -> Bool { store.videoOutputs.stages.contains { $0.stage == stage && $0.auditionWindow } }
        XCTAssertFalse(shown())
        await click(picture)
        try auditionGo()
        await inTime("its window opens by itself") { shown() }
        XCTAssertTrue(auditions(picture))
        guard case .success = await store.client.send({ .request(id: $0, .setAuditionWindows(open: false)) }) else {
            return XCTFail("close")
        }
        // The engine tells its windows at most once per 100 ms of device time.
        await inTime("closed") { !shown() }
        XCTAssertTrue(auditions(picture), "the cue runs on")
        let pane = await settings(.audition).auditionPane
        pane.render()
        XCTAssertTrue(pane.windowsButton.isEnabled)
        pane.windowsButton.performClick(nil)
        await inTime("the button opens it") { shown() }
        XCTAssertEqual(pane.messageLabel.stringValue, "")
    }

    /// A panic fades an Audition Preview as it does the rest: its mark stays until its sound has ended.
    func testAPanicKeepsAnAuditionPreviewsMarkUntilItsSoundHasEnded() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(rain)
        try press(" ", code: 49)
        await inTime { self.plays(self.rain) }
        await click(rain)  // GO moved the playhead on, and the selection with it
        try auditionPreview()
        await inTime("previewing beside its run") { self.beside(self.rain)?.icon == .audition }
        try escape()
        try await play(0.1)
        await soon { self.store.cueStates[self.rain]?.state == .stopping }
        XCTAssertEqual(beside(rain)?.icon, .audition, "still heard, still marked")
        XCTAssertTrue(store.auditioning.contains(rain))
        await inTime("gone with its sound") { self.beside(self.rain) == nil && self.store.auditioning.isEmpty }
        let now = try await heard()
        XCTAssertEqual(now.phones, 0)
    }

    /// The footer and Warnings name what still goes out in the show, and an audition patch that cannot play.
    func testTheFooterAndWarningsNameWhatGoesOutInTheShowAndAnAuditionPatchWithNoDevice() async throws {
        try await open()
        try await alwaysAudition(true)
        let label = wc.footer.auditionLabel
        func row(_ words: String) -> WarningRow? {
            WarningRows.make(store: store).first { $0.title.contains(words) || $0.detail.contains(words) }
        }
        await soon("sound goes to the show") {
            row(loc("warning.notice.always_audition"))?.detail.contains("audio") == true
        }
        try await choose(.audio, .patch(phones))
        try await choose(.midi, .unchanged)
        try await choose(.network, .unchanged)
        let kinds = "\(loc("footer.audition.kind.midi")), \(loc("footer.audition.kind.network"))"
        await soon("the footer names them") {
            label.stringValue == String(format: loc("footer.audition.inShow"), kinds, "Headphones")
        }
        await soon("so does the warning") {
            row(loc("warning.notice.always_audition"))?.detail.contains("MIDI, network") == true
        }
        try await choose(.midi, AuditionValue.none)
        try await choose(.network, AuditionValue.none)
        guard case .success = await engine.request(.loseDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("unplug")
        }
        let away = String(format: loc("footer.audition.unavailable"), "Headphones")
        await inTime("the footer says so") {
            label.stringValue == String(format: loc("footer.audition"), away)
        }
        await soon("Warnings names it") { row("“Headphones” cannot be used now") != nil }
        guard case .success = await engine.request(.restoreDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("plug in")
        }
        await inTime("and back") { label.stringValue == String(format: loc("footer.audition"), "Headphones") }
    }

    /// The count over Active Cues is the number of rows under it: a cue of the show that is previewed too is one.
    func testTheActiveCuesCountIsTheRowsShown() async throws {
        try await open()
        try await choose(.audio, .patch(phones))
        await click(rain)
        try press(" ", code: 49)
        await inTime { self.plays(self.rain) }
        await click(rain)  // GO moved the playhead on, and the selection with it
        try auditionPreview()
        await click(radio)
        try auditionGo()
        await inTime { self.auditions(self.radio) && self.store.auditioning.contains(self.rain) }
        let sidebar = wc.sidebar
        await soon { sidebar.activeCues.count == 2 }
        XCTAssertEqual(sidebar.activeTable.numberOfRows, 2)
        XCTAssertEqual(
            sidebar.tabs.label(forSegment: 1), String(format: loc("sidebar.tab.activeCues.count"), 2))
    }

    /// The Tools items show the key map's keys and act; they leave a key typed into a field alone, and the menu
    /// owns neither chord, so no warning says one was lost.
    func testTheToolsItemsShowTheKeyMapsKeysActAndLeaveTypingAlone() async throws {
        try await open()
        let (delegate, items) = try tools()
        let go = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.auditionGo(_:)) })
        let preview = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.auditionPreview(_:)) })
        await click(radio)
        XCTAssertTrue(delegate.validateMenuItem(go))
        XCTAssertTrue(delegate.validateMenuItem(preview))
        XCTAssertEqual(KeyChord(go.keyEquivalent, go.keyEquivalentModifierMask), KeyChord(" ", [.option]))
        XCTAssertEqual(KeyChord(preview.keyEquivalent, preview.keyEquivalentModifierMask), KeyChord("v", [.option]))
        let chords = HotkeyRules.menuChords(in: try XCTUnwrap(go.menu))
        XCTAssertFalse(chords.contains(KeyChord(" ", [.option])))
        XCTAssertFalse(chords.contains(KeyChord("v", [.option])))
        typing = true
        XCTAssertFalse(delegate.validateMenuItem(go), "Option-Space is the text's")
        XCTAssertFalse(delegate.validateMenuItem(preview))
        typing = false
        guard case .success = await store.send(command: .setWorkspaceKey(.auditionPreview, nil)) else {
            return XCTFail("clear")
        }
        await soon {
            _ = delegate.validateMenuItem(preview)
            return preview.keyEquivalent.isEmpty
        }
        XCTAssertTrue(delegate.validateMenuItem(go))
        delegate.auditionGo(go)
        await inTime { self.auditions(self.radio) }
        await wc.requestShowMode(true)
        await soon { self.wc.isShowMode }
        XCTAssertTrue(delegate.validateMenuItem(go), "in Show Mode too")
    }

    /// Reset and an import with a cue on a default key: the cue keeps it, that action gets none, and the rest
    /// of the keys come in; the message says so.
    func testAKeyMapResetLeavesACuesHotkeyToTheCueAndBringsTheRest() async throws {
        try await open()
        let hotkey = KeyChord("v", [.option]).hotkeyJSON
        guard case .success = await store.send(command: .setWorkspaceKey(.auditionPreview, nil)),
            case .success = await store.send(command: .setWorkspaceKey(.go, KeyChord("g").hotkeyJSON)),
            case .success = await store.send(command: .setProperty(rain, .triggers(hotkey: hotkey, enabled: true)))
        else { return XCTFail("setup") }
        await soon { self.store.model?.storedCueHotkeys.contains { $0.cue == self.rain } == true }
        let model = await settings(.keys).model
        let done = await model.apply(SettingsFile.defaults, groups: [.keys])
        XCTAssertTrue(done, model.message ?? "")
        await soon { self.store.model?.hotkey(.go) == KeyChord(" ").hotkeyJSON }
        XCTAssertNil(store.model?.hotkey(.auditionPreview), "the cue keeps Option-V")
        XCTAssertEqual(store.model?.hotkey(.auditionGo), KeyChord(" ", [.option]).hotkeyJSON)
        XCTAssertEqual(model.message?.contains(String(format: loc("settings.transfer.keysLeft"), 1)), true)
    }

    /// A cart's Preview button and Space are the app's own GO, so they audition while always audition is on; a
    /// tile's start button plays in the show.
    func testACartsPreviewButtonAuditionsAndATilesStartButtonPlaysInTheShow() async throws {
        try await open()
        try await alwaysAudition(true)
        await app.perform(.startSelected, on: wc, cues: [radio], audition: true).value
        await inTime("a tile's start") { self.plays(self.radio) }
        XCTAssertTrue(store.auditioning.isEmpty)
    }
}
