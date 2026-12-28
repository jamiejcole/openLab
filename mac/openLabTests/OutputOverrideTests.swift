// SPDX-License-Identifier: GPL-3.0-or-later

import Darwin
import XCTest

@testable import openLab

/// PB-10: the output override panel, the red mark on Network
/// cues, and what the real engine sends while the override is on. Each flow is one test, run on a
/// real engine through the app's own controller.
@MainActor
final class OutputOverrideTests: XCTestCase {
    private var app: AppController!
    private var real: TestEngine!
    private var keyDoc: ModelID?
    private var alerts: ScriptedAlerts!
    private var listener: UDPListener!

    private let net: ModelID = "00000000-0000-0000-0000-0000000000a1"
    private let intro: ModelID = "00000000-0000-0000-0000-00000000000a"
    private let tc: ModelID = "00000000-0000-0000-0000-0000000000a2"

    override func setUp() async throws {
        real = try await TestEngine.start()
        listener = try UDPListener()
        app = try makeApp(on: real)
    }

    override func tearDown() async throws {
        app?.closeAllWindows()
        app?.session.stop()
        real?.stop()
        app = nil
    }

    private func makeApp(on engine: TestEngine) throws -> AppController {
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        let controller = AppController(session: session, scheduler: ManualScheduler())
        alerts = ScriptedAlerts()
        controller.alerts = alerts
        controller.keyWindow = { [unowned self] in keyDoc.flatMap { app.windows[$0]?.window } }
        session.start()
        return controller
    }

    // MARK: Helpers

    /// Opens a copy of `template` with a Network cue at the top of its list (a one-line OSC message
    /// to the listener, continuing on its own into the cue below it); its window.
    private func openNetworkShow(_ template: String) async throws -> WorkspaceWindowController {
        let port = Int64(listener.port)
        let cue = try XCTUnwrap(JSONValue.parse(Self.networkCue(id: net)))
        let doc = try await real.open(template) { dir in
            let url = dir.appendingPathComponent("\(template).openlab")
            var file = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
            var workspace = try XCTUnwrap(file["workspace"])
            var patches = try XCTUnwrap(workspace["network_patches"]?.arrayValue)
            patches[0].set("port", .int(port))
            workspace.set("network_patches", .array(patches))
            var lists = try XCTUnwrap(workspace["cue_lists"]?.arrayValue)
            var cues = try XCTUnwrap(lists[0]["cues"]?.arrayValue)
            cues.insert(cue, at: 0)
            let patch = try XCTUnwrap(workspace["patches"]?.arrayValue?.first?["id"]?.stringValue)
            let timecode = try XCTUnwrap(JSONValue.parse(Self.timecodeCue(id: self.tc, patch: patch)))
            cues.append(timecode)
            lists[0].set("cues", .array(cues))
            workspace.set("cue_lists", .array(lists))
            file.set("workspace", workspace)
            try file.text().write(to: url, atomically: true, encoding: .utf8)
        }
        await assertEventually {
            self.app.windows[doc] != nil && self.app.session.stores[doc]?.model?.cue(self.net) != nil
        }
        return try XCTUnwrap(app.windows[doc])
    }

    private static func networkCue(id: ModelID) -> String {
        """
        {"id":"\(id)","number":"N","name":"Desk message","notes":"","color":"none","flagged":false,"armed":true,
         "pre_wait":0.0,"post_wait":0.0,"continue_mode":"auto_follow",
         "triggers":{"hotkey":null,"osc":null},"second_trigger":"nothing","second_trigger_on_release":false,
         "kind":{"type":"network","destination":"00000000-0000-0000-0000-000000000001","address":"/test",
                 "args":[{"type":"string","value":"hello"}]}}
        """
    }

    private static func timecodeCue(id: ModelID, patch: String) -> String {
        """
        {"id":"\(id)","number":"T","name":"Code","notes":"","color":"none","flagged":false,"armed":true,
         "pre_wait":0.0,"post_wait":0.0,"continue_mode":"do_not_continue",
         "triggers":{"hotkey":null,"osc":null},"second_trigger":"nothing","second_trigger_on_release":false,
         "kind":{"type":"timecode","patch":"\(patch)","channel":1,"rate":"fps_25","start_frame":0,"end_frame":null}}
        """
    }

    /// Runs the engine's device clock on until its next status has come.
    private func statusArrives(_ wc: WorkspaceWindowController) async {
        await assertEventually("a status came") {
            try? await self.real.advance(seconds: 0.3)
            return wc.store.status != nil
        }
    }

    /// The label of the mark in the status column's third slot (nil: none shown).
    private func overrideMark(_ cue: ModelID, in wc: WorkspaceWindowController) -> String? {
        overrideMarkView(cue, in: wc)?.accessibilityLabel()
    }

    private func overrideMarkView(_ cue: ModelID, in wc: WorkspaceWindowController) -> NSImageView? {
        let outline = wc.cueList.outlineView
        guard let node = wc.cueList.node(cue) else { return nil }
        let row = outline.row(forItem: node)
        let column = outline.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard row >= 0, column >= 0,
            let cell = outline.view(atColumn: column, row: row, makeIfNecessary: true) as? CueCell,
            !cell.images[2].isHidden, cell.images[2].accessibilityIdentifier() == "cue-override"
        else { return nil }
        return cell.images[2]
    }

    private func overrideShown(_ wc: WorkspaceWindowController) -> Bool {
        overrideMark(net, in: wc) == loc("cue.outputOverridden")
    }

    private func overrideCleared(_ wc: WorkspaceWindowController) -> Bool {
        overrideMark(net, in: wc) == nil
    }

    /// Turns the panel's switch (a click on the checkbox) and lets the engine's next status come.
    private func clickSwitch(thenWait done: (WorkspaceWindowController) -> Bool, _ windows: [WorkspaceWindowController])
        async
    {
        app.overrides.localOutputSwitch.performClick(nil)
        await assertEventually("the status followed the switch") {
            try? await self.real.advance(seconds: 0.3)
            return windows.allSatisfy(done)
        }
    }

    private func space() throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: " ", charactersIgnoringModifiers: " ", isARepeat: false, keyCode: 49))
    }

    private func overridesMenuItem() throws -> NSMenuItem {
        let window = try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.window") })
        return try XCTUnwrap(window.items.first { $0.title == loc("menu.window.overrides") })
    }

    // MARK: Flows

    func testOpenThePanel() async throws {
        let wc = try await openNetworkShow("Demo")
        keyDoc = app.windows.first { $0.value === wc }?.key
        await statusArrives(wc)
        XCTAssertFalse(app.overrides.isVisible)

        let item = try overridesMenuItem()
        XCTAssertEqual(item.keyEquivalent, "O")
        XCTAssertTrue(item.keyEquivalentModifierMask.contains(.command))  // an upper-case key is the shifted one
        let delegate = AppDelegate()
        delegate.appController = app
        _ = delegate.perform(try XCTUnwrap(item.action), with: item)

        let panel = try XCTUnwrap(app.overrides.panel)
        XCTAssertTrue(app.overrides.isVisible)
        XCTAssertTrue(panel.isFloatingPanel)
        XCTAssertEqual(app.overrides.localOutputSwitch.title, loc("overrides.localOutput"))
        XCTAssertEqual(app.overrides.localOutputSwitch.state, .on)
        XCTAssertTrue(app.overrides.localOutputSwitch.isEnabled)
        XCTAssertNil(overrideMark(net, in: wc))
        // Not modal: the workspace still takes GO.
        XCTAssertNil(NSApp.modalWindow)
    }

    func testSwitchNetworkOutputOff() async throws {
        let wc = try await openNetworkShow("Demo")
        wc.setShowMode(true)
        await assertEventually { wc.isShowMode }
        await statusArrives(wc)
        app.showOverrideControls()
        await clickSwitch(thenWait: overrideShown, [wc])

        XCTAssertTrue(wc.isShowMode, "the override changes no mode")
        XCTAssertFalse(wc.footer.isHidden)
        XCTAssertEqual(app.overrides.localOutputSwitch.state, .off)
        XCTAssertNil(NSApp.modalWindow)
        XCTAssertEqual(wc.footer.overrideLabel.stringValue, loc("outputOff.short.local"))
        XCTAssertTrue(wc.footer.alarmButton.isHidden)
        // A focused selection draws its marks white, so the colour is read on a row that is not selected.
        let outline = wc.cueList.outlineView
        let row = outline.row(forItem: wc.cueList.node(net))
        outline.selectRowIndexes([row], byExtendingSelection: false)
        outline.rowView(atRow: row, makeIfNecessary: true)?.isEmphasized = true
        XCTAssertFalse(try drawsRed(XCTUnwrap(overrideMarkView(net, in: wc)?.image)), "white on a focused selection")
        outline.deselectAll(nil)
        XCTAssertTrue(try drawsRed(XCTUnwrap(overrideMarkView(net, in: wc)?.image)), "the mark is drawn red")
    }

    /// Flow `network_output_off_by_kind`, what the app shows: output to other devices off leaves a cue to this
    /// computer unmarked and sending; the other way round it has the mark; the footer names the kind, and with
    /// both off says that all of it is off.
    func testNetworkOutputOffByKind() async throws {
        let wc = try await openNetworkShow("Demo")
        keyDoc = app.windows.first { $0.value === wc }?.key
        await statusArrives(wc)
        app.showOverrideControls()
        let panel = app.overrides
        let footer = wc.footer
        func click(_ button: NSButton, _ words: String?) async {
            button.performClick(nil)
            await assertEventually("the footer says \(words ?? "nothing")") {
                try? await self.real.advance(seconds: 0.3)
                return footer.overrideLabel.isHidden == (words == nil)
                    && (words == nil || footer.overrideLabel.stringValue == words)
            }
        }
        await click(panel.externalOutputSwitch, loc("outputOff.short.external"))
        await assertEventually { panel.externalOutputSwitch.state == .off }
        XCTAssertEqual(panel.localOutputSwitch.state, .on)
        XCTAssertTrue(overrideCleared(wc), "the cue goes to this computer")
        XCTAssertNil(app.handleKeyDown(try space()))
        var received: Data?
        await assertEventually("the message arrives") {
            try? await self.real.advance(seconds: 0.1)
            received = received ?? self.listener.receive()
            return received != nil
        }

        await click(panel.externalOutputSwitch, nil)
        await click(panel.localOutputSwitch, loc("outputOff.short.local"))
        await assertEventually("the mark") { self.overrideShown(wc) }
        await click(panel.externalOutputSwitch, loc("outputOff.short.both"))
        XCTAssertTrue(overrideShown(wc))
        await click(panel.localOutputSwitch, loc("outputOff.short.external"))
        await assertEventually("the mark goes") { self.overrideCleared(wc) }
    }

    /// The opaque pixels of `image` are red (the tint is part of the drawn image).
    private func drawsRed(_ image: NSImage) throws -> Bool {
        let rep = try XCTUnwrap(image.tiffRepresentation.flatMap(NSBitmapImageRep.init(data:)))
        var red = 0
        var other = 0
        for x in 0..<rep.pixelsWide {
            for y in 0..<rep.pixelsHigh {
                guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), c.alphaComponent > 0.5 else { continue }
                if c.redComponent > 0.6 && c.greenComponent < 0.45 && c.blueComponent < 0.45 {
                    red += 1
                } else {
                    other += 1
                }
            }
        }
        return red > 0 && other == 0
    }

    func testAFailedSendPutsTheSwitchBackBeepsAndLogs() async throws {
        let wc = try await openNetworkShow("Demo")
        await statusArrives(wc)
        var beeps = 0
        app.beep = { beeps += 1 }
        app.showOverrideControls()
        app.session.appClient.stop()
        await assertEventually { self.app.session.appClient.state != .connected }
        app.overrides.localOutputSwitch.performClick(nil)
        await assertEventually("switch back on") { self.app.overrides.localOutputSwitch.state == .on }
        XCTAssertEqual(beeps, 1)
        XCTAssertTrue(wc.store.logEntries.contains { $0.level == .error })
    }

    func testWithNoWorkspaceTheSwitchIsDisabledAndTheNoteSaysSo() async throws {
        app.showOverrideControls()
        XCTAssertFalse(app.overrides.localOutputSwitch.isEnabled)
        XCTAssertEqual(app.overrides.note.stringValue, loc("overrides.noWorkspace"))
    }

    /// The panel never takes the keys, so GO still works with it up and nothing in it can steal them.
    func testThePanelNeverBecomesKeyAndGoStillWorks() async throws {
        let wc = try await openNetworkShow("Demo")
        keyDoc = app.windows.first { $0.value === wc }?.key
        await statusArrives(wc)
        app.showOverrideControls()
        let panel = try XCTUnwrap(app.overrides.panel)
        XCTAssertFalse(panel.canBecomeKey)
        XCTAssertFalse(panel.canBecomeMain)
        XCTAssertFalse(app.overrides.note.isSelectable)
        panel.makeKeyAndOrderFront(nil)
        XCTAssertFalse(panel.isKeyWindow)
        XCTAssertNil(app.handleKeyDown(try space()))
        await assertEventually("GO started the follow") {
            try? await self.real.advance(seconds: 0.1)
            return wc.store.cueStates[self.intro]?.state == .running
        }
    }

    func testACueRunWhileOverriddenSendsNothing() async throws {
        let wc = try await openNetworkShow("Demo")
        keyDoc = app.windows.first { $0.value === wc }?.key
        await statusArrives(wc)
        app.showOverrideControls()
        await clickSwitch(thenWait: overrideShown, [wc])

        XCTAssertNil(app.handleKeyDown(try space()), "GO is taken")
        // The cue ran and its auto-follow started the cue below it.
        await assertEventually("the follow started Intro") {
            try? await self.real.advance(seconds: 0.1)
            return wc.store.cueStates[self.intro]?.state == .running
        }
        XCTAssertNotEqual(wc.store.cueStates[net]?.state, .broken)
        XCTAssertTrue(wc.store.problems[net]?.isEmpty ?? true)
        XCTAssertTrue(wc.store.warnings.isEmpty)
        XCTAssertTrue(wc.store.runtimeWarnings.isEmpty)
        XCTAssertNil(listener.receive(), "nothing was sent")
    }

    func testSwitchBackOn() async throws {
        let wc = try await openNetworkShow("Demo")
        keyDoc = app.windows.first { $0.value === wc }?.key
        await statusArrives(wc)
        app.showOverrideControls()
        await clickSwitch(thenWait: overrideShown, [wc])
        XCTAssertNil(app.handleKeyDown(try space()))
        await assertEventually("the follow started Intro") {
            try? await self.real.advance(seconds: 0.1)
            return wc.store.cueStates[self.intro]?.state == .running
        }

        await clickSwitch(thenWait: overrideCleared, [wc])
        XCTAssertEqual(app.overrides.localOutputSwitch.state, .on)
        // Back to the first cue, then GO again.
        guard case .success = await app.run(.resetAll, on: wc.store).value else { return XCTFail("reset") }
        await assertEventually { wc.store.cueStates[self.intro]?.state != .running }
        XCTAssertNil(app.handleKeyDown(try space()))
        var received: Data?
        await assertEventually("the listener got the message") {
            try? await self.real.advance(seconds: 0.1)
            received = received ?? self.listener.receive()
            return received != nil
        }
        XCTAssertNotNil(received?.range(of: Data("/test".utf8)))
        XCTAssertNotNil(received?.range(of: Data("hello".utf8)))
        XCTAssertNil(listener.receive(), "the run while overridden sent nothing: only this one arrived")
    }

    func testTheSwitchAppliesToEveryOpenWorkspace() async throws {
        let first = try await openNetworkShow("Demo")
        let second = try await openNetworkShow("Second")
        XCTAssertTrue(first !== second)
        await statusArrives(first)
        await statusArrives(second)
        app.showOverrideControls()
        await clickSwitch(thenWait: overrideShown, [first, second])

        // One panel however often it is asked for.
        let panel = app.overrides.panel
        app.showOverrideControls()
        XCTAssertNotNil(panel)
        XCTAssertTrue(app.overrides.panel === panel)
        XCTAssertEqual(app.overrides.localOutputSwitch.state, .off)
    }

    /// Flow `input_off_is_seen_everywhere`: both network input switches off, and the footer says so in every open
    /// workspace, wide and at the least width, in Edit and Show Mode; so do entering Show Mode, the Warnings page
    /// and the OSC pages, where Capture hears nothing. On again, all of it goes.
    func testInputOffIsSeenEverywhere() async throws {
        let first = try await openNetworkShow("Demo")
        let second = try await openNetworkShow("Second")
        let both = [first, second]
        for wc in both {
            await statusArrives(wc)
            XCTAssertTrue(wc.footer.inputOffMark.isHidden)
        }
        app.showOverrideControls()
        let settings = first.settingsWindow
        await settings.model.refresh()
        settings.show(page: .oscControls)
        let capture = try XCTUnwrap(settings.oscCaptureButtons[.go])
        capture.performClick(nil)
        XCTAssertEqual(settings.oscCaptureAction, .go, "it waits while OSC is heard")

        app.overrides.externalInputSwitch.performClick(nil)
        let external = loc("inputOff.short.external")
        await assertEventually("the footers say so") {
            try? await self.real.advance(seconds: 0.3)
            return both.allSatisfy { $0.footer.overrideLabel.stringValue == external }
        }
        // The panel shows the first workspace's status, a turn of the main queue after that has come.
        await assertEventually("the panel's box follows") { self.app.overrides.externalInputSwitch.state == .off }
        XCTAssertEqual(app.overrides.localInputSwitch.state, .on)
        await assertEventually { settings.oscInputOffLabels[1].stringValue == loc("inputOff.long.external") }
        XCTAssertEqual(settings.oscCaptureAction, .go, "this computer is still heard")
        app.overrides.localInputSwitch.performClick(nil)
        let words = external + " · " + loc("inputOff.short.local")
        await assertEventually("both kinds are named") {
            try? await self.real.advance(seconds: 0.3)
            return both.allSatisfy { $0.footer.overrideLabel.stringValue == words }
        }
        XCTAssertEqual(app.overrides.localOutputSwitch.state, .on, "the output switch is its own")

        await assertEventually("Capture ends its wait and is off") {
            settings.oscCaptureAction == nil && !capture.isEnabled
        }
        XCTAssertEqual(settings.oscInputOffLabels[1].stringValue, loc("inputOff.captureNothing"))
        XCTAssertFalse(settings.oscInputOffLabels[1].isHidden)
        XCTAssertEqual(settings.oscInputOffLabels[0].stringValue, loc("inputOff.long.both"))
        await assertEventually("the Warnings page lists it") {
            both.allSatisfy { wc in
                WarningRows.make(store: wc.store).contains {
                    "\($0.title) \($0.detail)".contains(loc("warning.notice.network_input_off"))
                }
            }
        }

        let window = try XCTUnwrap(first.window)
        let footer = first.footer
        for size in [NSSize(width: 1200, height: 800), window.contentMinSize] {
            for showMode in [false, true] {
                window.setContentSize(size)
                first.setShowMode(showMode)
                await assertEventually("the mode follows") { first.isShowMode == showMode }
                window.contentView?.layoutSubtreeIfNeeded()
                let mark = footer.inputOffMark
                let context = "\(size) show mode \(showMode)"
                XCTAssertFalse(mark.isHidden, context)
                XCTAssertNotNil(mark.image, context)
                XCTAssertEqual(mark.toolTip, loc("inputOff.long.both"), context)
                let drawn = mark.convert(mark.bounds, to: footer)
                XCTAssertGreaterThanOrEqual(drawn.width, mark.intrinsicContentSize.width, context)
                XCTAssertTrue(footer.bounds.contains(drawn), "\(context): \(drawn)")
                if showMode {
                    XCTAssertEqual(footer.noticeLabel.stringValue, loc("inputOff.long.both"), context)
                }
                XCTAssertEqual(window.contentView?.bounds.width, size.width, "\(context): the footer never widens it")
            }
        }
        XCTAssertTrue(alerts.log.isEmpty, "nothing asks")

        app.overrides.externalInputSwitch.performClick(nil)
        app.overrides.localInputSwitch.performClick(nil)
        await assertEventually("all of it goes") {
            try? await self.real.advance(seconds: 0.3)
            return both.allSatisfy { $0.footer.inputOffMark.isHidden && $0.footer.overrideLabel.isHidden }
        }
        await assertEventually { settings.oscInputOffLabels.allSatisfy(\.isHidden) }
        XCTAssertEqual(footer.noticeLabel.stringValue, "", "nor does the line said on entering Show Mode stay")
    }

    /// The engine ends with the app (quit), so a relaunch starts with the switch on.
    func testAfterRelaunchTheSwitchIsOnAgain() async throws {
        let wc = try await openNetworkShow("Demo")
        await statusArrives(wc)
        app.showOverrideControls()
        await clickSwitch(thenWait: overrideShown, [wc])
        await app.session.shutdown()
        app.closeAllWindows()

        let next = try await TestEngine.start()
        defer { next.stop() }
        app = try makeApp(on: next)
        let doc = try await next.open("Demo")
        await assertEventually { self.app.windows[doc] != nil && self.app.session.stores[doc]?.model != nil }
        let again = try XCTUnwrap(app.windows[doc])
        await assertEventually("a status came") {
            try? await next.advance(seconds: 0.3)
            return again.store.status != nil
        }
        app.showOverrideControls()
        await assertEventually { self.app.overrides.localOutputSwitch.state == .on }
    }

    /// Flow "Overridden Timecode cue shows the overridden mark" and "Timecode output override stops LTC"
    /// (the footer's red message): the timecode switch puts the mark on the Timecode cue and not on the
    /// Network cue, the footer says an override is engaged, and switching it back off removes both.
    func testTheTimecodeSwitchMarksTimecodeCuesAndTheFooterSaysAnOverrideIsOn() async throws {
        let wc = try await openNetworkShow("Demo")
        await statusArrives(wc)
        app.showOverrideControls()
        XCTAssertTrue(wc.footer.overrideLabel.isHidden)
        app.overrides.timecodeSwitch.performClick(nil)
        await assertEventually("the status followed the switch") {
            try? await self.real.advance(seconds: 0.3)
            return wc.store.status?.timecodeOutputDisabled == true
        }
        XCTAssertEqual(overrideMark(tc, in: wc), loc("cue.outputOverridden"))
        XCTAssertNil(overrideMark(net, in: wc), "the network override is off")
        XCTAssertFalse(wc.footer.overrideLabel.isHidden)
        XCTAssertEqual(wc.footer.overrideLabel.stringValue, loc("footer.override"))
        app.overrides.timecodeSwitch.performClick(nil)
        await assertEventually("the override went off") {
            try? await self.real.advance(seconds: 0.3)
            return wc.store.status?.timecodeOutputDisabled == false
        }
        XCTAssertNil(overrideMark(tc, in: wc))
        XCTAssertTrue(wc.footer.overrideLabel.isHidden)
    }

    /// Flow "Overrides are independent": with both on, switching the timecode one off leaves the network
    /// mark and the footer message.
    func testSwitchingOneOverrideOffLeavesTheOther() async throws {
        let wc = try await openNetworkShow("Demo")
        await statusArrives(wc)
        app.showOverrideControls()
        for box in [app.overrides.localOutputSwitch, app.overrides.timecodeSwitch] {
            box.performClick(nil)
            await assertEventually("the status followed") {
                try? await self.real.advance(seconds: 0.3)
                return wc.store.status != nil
            }
        }
        await assertEventually("both on") {
            try? await self.real.advance(seconds: 0.3)
            return wc.store.status?.networkOutput.localDisabled == true
                && wc.store.status?.timecodeOutputDisabled == true
        }
        app.overrides.timecodeSwitch.performClick(nil)
        await assertEventually("timecode back on") {
            try? await self.real.advance(seconds: 0.3)
            return wc.store.status?.timecodeOutputDisabled == false
        }
        XCTAssertTrue(wc.store.status?.networkOutput.localDisabled == true)
        XCTAssertTrue(overrideShown(wc), "the network cue keeps its mark")
        XCTAssertNil(overrideMark(tc, in: wc))
        XCTAssertFalse(wc.footer.overrideLabel.isHidden, "the footer message stays")
    }
}
