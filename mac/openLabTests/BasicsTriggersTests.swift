// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The rules behind the Basics and Triggers additions, without an engine: the shown colour, the row
/// patterns, the walk past skipped cues, the duck level's text, the trigger switch and Paste Properties.
@MainActor
final class BasicsTriggersRuleTests: XCTestCase {
    private func memo(_ id: String, _ extra: [String: JSONValue] = [:]) -> JSONValue {
        var raw = TestSnapshots.cueJSON(id: id, number: nil, name: id, kind: .object(["type": .string("memo")]))
        for (k, v) in extra { raw.set(k, v) }
        return raw
    }

    private func model(_ cues: [JSONValue]) throws -> WorkspaceModel {
        WorkspaceModel(
            id: "w", name: "w", settings: .object([:]), patches: [], networkPatches: [],
            cueLists: [CueList(id: "l", name: "Main", cues: try cues.map { try Cue(json: $0) })])
    }

    private static let skipped: [String: JSONValue] = ["armed": .bool(false), "skip_if_disarmed": .bool(true)]

    func testTheSecondColourShowsOnlyOncePlayedAndAnUnknownColourIsNone() throws {
        let cue = try Cue(json: memo("a", ["color": .string("red"), "second_color": .string("light_blue")]))
        XCTAssertEqual(CueKindStyle.shownColour(of: cue, played: false), "red")
        XCTAssertEqual(CueKindStyle.shownColour(of: cue, played: true), "light_blue")
        let none = try Cue(json: memo("b", ["color": .string("red")]))
        XCTAssertEqual(CueKindStyle.shownColour(of: none, played: true), "red", "no second colour: the first stays")
        let odd = try Cue(json: memo("c", ["color": .string("chartreuse"), "second_color": .string("teal")]))
        XCTAssertNil(CueKindStyle.colours[CueKindStyle.shownColour(of: odd, played: true)], "drawn as none")
        XCTAssertEqual(CueKindStyle.basicColours.count, 8)
        XCTAssertEqual(CueKindStyle.extendedColours.count, 12)
        for key in InspectorViewController.colours where key != "none" {
            XCTAssertNotNil(CueKindStyle.colours[key], key)
            XCTAssertNotEqual(loc("cue.colour.\(key)"), "cue.colour.\(key)", "\(key) has a name")
        }
    }

    func testADisarmedRowIsStripedAndASkippedOneHasItsOwnPatternAndTheBoxDoesNothingArmed() throws {
        XCTAssertNil(RowPattern.of(try Cue(json: memo("a"))))
        XCTAssertNil(RowPattern.of(try Cue(json: memo("b", ["skip_if_disarmed": .bool(true)]))), "armed: no effect")
        XCTAssertEqual(RowPattern.of(try Cue(json: memo("c", ["armed": .bool(false)]))), .disarmed)
        XCTAssertEqual(RowPattern.of(try Cue(json: memo("d", Self.skipped))), .skipped)
    }

    func testTheDuckLevelReadsSignedNumbersAndInfAndHoldsTheRange() {
        XCTAssertEqual(OthersLevel.parse("-12"), -12)
        XCTAssertEqual(OthersLevel.parse("6"), 6, "a number without a sign boosts")
        XCTAssertEqual(OthersLevel.parse("+6 dB"), 6)
        XCTAssertEqual(OthersLevel.parse("-3,5"), -3.5)
        XCTAssertEqual(OthersLevel.parse("-inf"), LevelText.silence)
        XCTAssertEqual(OthersLevel.parse("40"), 12, "held at the most a boost can be")
        XCTAssertEqual(OthersLevel.parse("-500"), LevelText.silence)
        XCTAssertNil(OthersLevel.parse("loud"))
        XCTAssertNil(OthersLevel.parse("nan"))
        XCTAssertEqual(OthersLevel.format(-12), "-12")
        XCTAssertEqual(OthersLevel.format(-120), "-inf")
        XCTAssertEqual(OthersLevel.format(2.5), "2.5")
        XCTAssertTrue(OthersLevel.isBoost("+1"))
        XCTAssertFalse(OthersLevel.isBoost("0"))
        XCTAssertFalse(OthersLevel.isBoost("x"), "unreadable text keeps the duck wording")
    }

    /// A typed value of a fade-out or duck keeps the rest of that cue's own setting, and a bad
    /// value is refused before it is sent.
    func testATypedOthersValueKeepsTheCuesOwnSettingAndBadTextIsRefused() throws {
        let cue = try Cue(
            json: memo(
                "a",
                [
                    "fade_and_stop_others": .object([
                        "enabled": .bool(false), "scope": .string("all"), "duration": .double(5),
                    ]),
                    "duck_others": .object(["enabled": .bool(true), "db": .double(-6), "duration": .double(2)]),
                ]))
        let fade = InspectorEdit.othersCommand(.fadeOthersTime, text: "3", cue: cue)
        XCTAssertEqual(
            try fade.get()?.json["property"],
            CueProperty.fadeAndStopOthers(enabled: false, scope: "all", duration: 3).json)
        let db = InspectorEdit.othersCommand(.duckDb, text: "+4", cue: cue)
        XCTAssertEqual(try db.get()?.json["property"], CueProperty.duckOthers(enabled: true, db: 4, duration: 2).json)
        XCTAssertEqual(try InspectorEdit.othersCommand(.duckTime, text: "2", cue: cue).get(), nil, "unchanged")
        XCTAssertThrowsError(try InspectorEdit.othersCommand(.duckDb, text: "loud", cue: cue).get())
        XCTAssertThrowsError(try InspectorEdit.othersCommand(.duckTime, text: "25:00:00", cue: cue).get())
        // A show without the keys has the defaults: off, peers, 1 s, -12 dB.
        let bare = try Cue(json: memo("b"))
        XCTAssertEqual(InspectorEdit.fadeOthers(bare).scope, "peers")
        XCTAssertEqual(InspectorEdit.duckOthers(bare).db, -12)
    }

    /// A switched-off hotkey takes no key press and clashes with no cue, but the key map may still
    /// not take it (the engine refuses a cue's key there either way).
    func testASwitchedOffHotkeyIsNotACueKeyButStillACueKeyForTheKeyMap() throws {
        let k = KeyChord("k", []).hotkeyJSON ?? .null
        let m = try model([
            memo("on", ["triggers": .object(["hotkey": k, "hotkey_enabled": .bool(true)])]),
            memo("off", ["triggers": .object(["hotkey": k, "hotkey_enabled": .bool(false)])]),
            memo("old", ["triggers": .object(["hotkey": KeyChord("j", []).hotkeyJSON ?? .null])]),
        ])
        XCTAssertEqual(m.cueHotkeys.map(\.cue), ["on", "old"], "a show from before the switch has it on")
        XCTAssertEqual(m.storedCueHotkeys.map(\.cue), ["on", "off", "old"])
    }

    func testPastePropertiesCarriesTheNewBasicsAndTriggers() throws {
        let source = try Cue(
            json: memo(
                "s",
                [
                    "second_color": .string("pink"), "auto_load": .bool(true), "skip_if_disarmed": .bool(true),
                    "fade_and_stop_others": .object([
                        "enabled": .bool(true), "scope": .string("list"), "duration": .double(4),
                    ]),
                    "duck_others": .object(["enabled": .bool(true), "db": .double(3), "duration": .double(0.5)]),
                ]))
        let target = try Cue(json: memo("t"))
        let offered = PasteProperty.offered(from: source, to: [target])
        XCTAssertTrue(offered[0].properties.contains(.secondColour))
        XCTAssertTrue(offered[0].properties.contains(.autoLoad))
        XCTAssertTrue(offered[0].properties.contains(.skipIfDisarmed))
        XCTAssertEqual(offered[1].category, .triggers)
        XCTAssertTrue(offered[1].properties.contains(.fadeAndStopOthers))
        XCTAssertTrue(offered[1].properties.contains(.duckOthers))
        let sent = PasteProperty.commands(
            [.secondColour, .autoLoad, .skipIfDisarmed, .fadeAndStopOthers, .duckOthers], from: source, to: [target])
        XCTAssertEqual(
            sent.compactMap { $0.json["property"] },
            [
                CueProperty.secondColor("pink").json, CueProperty.autoLoad(true).json,
                CueProperty.skipIfDisarmed(true).json,
                CueProperty.fadeAndStopOthers(enabled: true, scope: "list", duration: 4).json,
                CueProperty.duckOthers(enabled: true, db: 3, duration: 0.5).json,
            ])
        for p in [PasteProperty.secondColour, .autoLoad, .skipIfDisarmed, .fadeAndStopOthers, .duckOthers] {
            XCTAssertNotEqual(loc(p.titleKey), p.titleKey)
        }
    }

    // MARK: Wall-clock trigger

    /// Hours, minutes and seconds are read from the right (`10:30` is 00:10:30, QLab 5 manual p. 129);
    /// the 12-hour clock takes 1 to 12 in the half its AM or PM says; anything else is refused.
    func testATypedWallClockTimeIsReadFromTheRightOnEitherClock() {
        typealias T = WallClockTrigger
        XCTAssertTrue(T.parse("10:30", twelveHour: false, pm: false)! == (0, 10, 30))
        XCTAssertTrue(T.parse("5", twelveHour: false, pm: false)! == (0, 0, 5))
        XCTAssertTrue(T.parse(" 19:25:00 ", twelveHour: false, pm: false)! == (19, 25, 0))
        XCTAssertTrue(T.parse("7:25:00", twelveHour: true, pm: true)! == (19, 25, 0))
        XCTAssertTrue(T.parse("12:00:00", twelveHour: true, pm: false)! == (0, 0, 0), "12 AM is midnight")
        XCTAssertTrue(T.parse("12:00:00", twelveHour: true, pm: true)! == (12, 0, 0), "12 PM is noon")
        for bad in ["", "24:00:00", "1:60:00", "0:0:60", "1:2:3:4", "a:00", "1::2", "-1:00", "13:00:00x", "123"] {
            XCTAssertNil(T.parse(bad, twelveHour: false, pm: false), bad)
        }
        XCTAssertNil(T.parse("13:00:00", twelveHour: true, pm: false))
        XCTAssertNil(T.parse("١٢:٠٠", twelveHour: false, pm: false), "digits are ASCII")
    }

    /// The trigger as the file holds it, shown and summarised; absent, a new cue's.
    func testTheWallClockTriggerReadsAndWritesTheFileFormAndNamesItsDays() throws {
        let bare = WallClockTrigger(json: nil)
        XCTAssertEqual(bare, WallClockTrigger())
        XCTAssertFalse(bare.enabled)
        XCTAssertEqual(bare.display, "00:00:00")
        XCTAssertEqual(bare.daysSummary, loc("inspector.wallClock.everyDay"))
        var t = WallClockTrigger()
        t.enabled = true
        t.hours = 19
        t.minutes = 25
        t.days = [1, 3, 5]
        t.twelveHour = true
        XCTAssertEqual(WallClockTrigger(json: t.json), t, "round trip")
        XCTAssertEqual(t.json["days"], .array([.string("monday"), .string("wednesday"), .string("friday")]))
        XCTAssertEqual(t.display, "7:25:00")
        XCTAssertTrue(t.isPM)
        XCTAssertEqual(
            t.daysSummary,
            ["monday", "wednesday", "friday"].map { loc("inspector.wallClock.short.\($0)") }
                .joined(separator: ", "))
        t.days = Set(1...5)
        XCTAssertEqual(t.daysSummary, loc("inspector.wallClock.weekdays"))
        t.days = [0, 6]
        XCTAssertEqual(t.daysSummary, loc("inspector.wallClock.weekend"))
        for key in ["enabled", "time", "format", "days", "everyDay", "lastDay"] {
            XCTAssertNotEqual(loc("inspector.wallClock.\(key)"), "inspector.wallClock.\(key)", key)
        }
    }

    /// Paste Cue Properties lists the time-of-day trigger under Triggers (QLab 5, manual p. 154: its
    /// sheet has a Triggers category); pasted, it replaces the cue's own and the cue keeps its hotkey.
    func testPastePropertiesCarriesTheWallClockTriggerAndKeepsTheTargetsHotkey() throws {
        var t = WallClockTrigger()
        t.enabled = true
        t.hours = 19
        t.days = [5, 6]
        let source = try Cue(json: memo("s", ["triggers": .object(["hotkey": .null, "wall_clock": t.json])]))
        let k = try XCTUnwrap(KeyChord("k", []).hotkeyJSON)
        let target = try Cue(
            json: memo("t", ["triggers": .object(["hotkey": k, "hotkey_enabled": .bool(true)])]))
        let offered = PasteProperty.offered(from: source, to: [target])
        XCTAssertTrue(offered.contains { $0.category == .triggers && $0.properties.contains(.wallClock) })
        let sent = PasteProperty.commands([.wallClock], from: source, to: [target])
        XCTAssertEqual(sent.count, 1)
        let value = sent.first?.json["property"]?["value"]
        XCTAssertEqual(value?["wall_clock"], t.json)
        XCTAssertEqual(value?["hotkey"], k, "the target keeps its hotkey")
        XCTAssertEqual(value?["hotkey_enabled"], .bool(true))
        XCTAssertNotEqual(loc(PasteProperty.wallClock.titleKey), PasteProperty.wallClock.titleKey)
    }

    /// Editing the hotkey keeps the cue's wall-clock trigger, and a wall-clock edit keeps the hotkey:
    /// the triggers go to the engine whole.
    func testAHotkeyEditKeepsTheWallClockTriggerAndAWallClockEditKeepsTheHotkey() throws {
        var t = WallClockTrigger()
        t.enabled = true
        t.hours = 8
        let k = KeyChord("k", []).hotkeyJSON
        let cue = try Cue(
            json: memo(
                "a", ["triggers": .object(["hotkey": k ?? .null, "hotkey_enabled": .bool(true), "wall_clock": t.json])])
        )
        let hotkey = InspectorEdit.setTriggers(cue, hotkey: .some(nil))
        XCTAssertEqual(hotkey.json["property"]?["value"]?["wall_clock"], t.json)
        // A cue's timecode trigger (TRG-04) rides along with every edit of the others.
        let timecode: JSONValue = .object(["enabled": .bool(true), "hours": .int(1), "fraction": .int(12)])
        let timed = try Cue(
            json: memo(
                "b", ["triggers": .object(["hotkey": .null, "hotkey_enabled": .bool(true), "timecode": timecode])]))
        XCTAssertEqual(
            InspectorEdit.setTriggers(timed, hotkey: .some(k)).json["property"]?["value"]?["timecode"], timecode)
        XCTAssertEqual(
            InspectorEdit.setWallClock(timed) { $0.enabled = true }?.json["property"]?["value"]?["timecode"], timecode)
        let clock = try XCTUnwrap(InspectorEdit.setWallClock(cue) { $0.minutes = 5 })
        XCTAssertEqual(clock.json["property"]?["value"]?["hotkey"], k)
        XCTAssertEqual(clock.json["property"]?["value"]?["wall_clock"]?["minutes"], .int(5))
        XCTAssertNil(InspectorEdit.setWallClock(cue) { $0.minutes = 0 }, "no change, nothing sent")
        XCTAssertThrowsError(try InspectorEdit.wallClockCommand(text: "25:00:00", cue: cue).get())
        XCTAssertEqual(
            try InspectorEdit.wallClockCommand(text: "10:30", cue: cue).get()?.json["property"]?["value"]?[
                "wall_clock"],
            {
                var u = t
                u.hours = 0
                u.minutes = 10
                u.seconds = 30
                return u.json
            }())
    }
}

/// The Basics and Triggers flows of #633, each done as the operator does them in a workspace window
/// on the real engine; what is checked is what the window draws (rows, marks, the masthead, the
/// controls) and what is heard (a cue's meter). Nothing here needs the window to be frontmost: clicks
/// go to the controls, keys to the app's key handling.
extension PlayheadFlowTests {
    private var inspector: InspectorViewController { wc.inspector }

    // MARK: Doing what the operator does

    private func memos(_ count: Int) async throws -> [ModelID] {
        var ids: [ModelID] = []
        for _ in 0..<count {
            let made = await wc.editor.add(.memo, after: ids.last.map { [$0] })
            ids.append(try XCTUnwrap(made, "memo added"))
        }
        await assertEventually("the rows are drawn") { ids.allSatisfy { self.wc.cueList.node($0) != nil } }
        return ids
    }

    /// Audio cues playing `seconds` of a tone, added after the last row.
    private func tones(_ count: Int, seconds: Double = 30, parent: ModelID? = nil) async throws -> [ModelID] {
        let dir = try XCTUnwrap(try tempFiles(["x.txt"]).first).deletingLastPathComponent()
        var urls: [URL] = []
        for i in 0..<count {
            let url = dir.appendingPathComponent("tone-\(UUID().uuidString)-\(i).wav")
            try writeWAV(url, seconds: seconds)
            urls.append(url)
        }
        let index = parent.flatMap { store.model?.cue($0)?.children.count } ?? (wc.cueList.roots.count)
        let ids = await wc.editor.addFiles(urls, parent: parent, index: index)
        XCTAssertEqual(ids.count, count)
        // The probes are reported as device time moves.
        await assertEventually("probed") {
            try? await self.play(0.01)
            return ids.allSatisfy { self.store.mediaDurations[$0]?.file != nil }
        }
        return ids
    }

    private func select(_ ids: [ModelID]) async {
        wc.cueList.selectAsUser(ids)
        await assertEventually("the inspector shows them") { self.inspector.selection == ids }
    }

    private func tick(_ check: NSButton, _ on: Bool) {
        XCTAssertTrue(check.isEnabled, "the box can be clicked")
        if (check.state == .on) != on { check.performClick(nil) }
    }

    private func pick(_ popup: NSPopUpButton, _ key: String) throws {
        let index = try XCTUnwrap(popup.itemArray.firstIndex { ($0.representedObject as? String) == key })
        popup.selectItem(at: index)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
    }

    /// Types `text` in `field` through its field editor and presses Return (`enter`).
    private func typeIn(_ field: NSTextField, _ text: String, enter: Bool = true) throws {
        XCTAssertTrue(field.isEnabled)
        XCTAssertFalse(field.isHiddenOrHasHiddenAncestor || field.window == nil, "the field is on screen")
        // A field still being typed in keeps its editor; making it first responder again would end that.
        if field.currentEditor() == nil { XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field)) }
        // A click selects the field's text, which gives it the field editor (as a click on it does).
        if field.currentEditor() == nil { field.selectText(nil) }
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
        if enter { editor.doCommand(by: #selector(NSResponder.insertNewline(_:))) }
    }

    /// Space as the key monitor takes it, then a tenth of a second.
    private func go() async throws {
        let before = goes()
        XCTAssertNil(app.handleKeyDown(try key(" ", code: 49)), "Space is GO")
        await assertEventually("GO was sent") { self.goes() == before + 1 }
        await sync()
        try await play(0.1)
    }

    private func raw(_ id: ModelID, _ key: String) -> JSONValue? { store.model?.cue(id)?.raw[key] }

    // MARK: What the window shows

    private func rowView(_ id: ModelID) throws -> CueRowView {
        let ov = wc.cueList.outlineView
        let row = ov.row(forItem: try XCTUnwrap(wc.cueList.node(id)))
        return try XCTUnwrap(ov.rowView(atRow: row, makeIfNecessary: true) as? CueRowView)
    }

    private func tint(_ id: ModelID) throws -> NSColor? { try rowView(id).tint }

    private func colour(_ key: String) -> NSColor? { CueKindStyle.colours[key]?.tint }

    /// The label of status image `index` (0: playhead, 1: state) drawn in `id`'s row.
    private func mark(_ id: ModelID, _ index: Int) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard let cell = ov.view(atColumn: col, row: ov.row(forItem: node), makeIfNecessary: true) as? CueCell,
            !cell.images[index].isHidden
        else { return nil }
        return cell.images[index].accessibilityLabel()
    }

    private func state(_ id: ModelID) -> String? { mark(id, 1) }

    /// The loudest level of `id`'s first channel over three tenths of a second, read from the meter
    /// its Levels tab draws (meters are kept only for a meter on screen). The cues and the tab shown
    /// before are shown again after.
    private func peak(_ id: ModelID) async throws -> Float {
        let shown = inspector.selection
        let tab = inspector.tabView.selectedTabViewItem?.identifier as? String
        await select([id])
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        store.meters.reset()
        var loudest: Float = 0
        for _ in 0..<3 {
            try await play(0.1)
            store.meters.tick(0)
            loudest = max(loudest, store.meters.level(.cue(id), channel: 0))
        }
        if !shown.isEmpty, shown != [id] {
            await select(shown)
            if let tab { inspector.tabView.selectTabViewItem(withIdentifier: tab) }
        }
        return loudest
    }

    // MARK: Flows

    func testAutoLoadIsTickedOnCue2GoOnCue1ShowsCue2Loaded() async throws {
        let cues = try await tones(3)
        await select([cues[1]])
        tick(inspector.autoLoadCheck, true)
        await assertEventually("cue 2 auto-loads") { self.raw(cues[1], "auto_load") == .bool(true) }
        click(cues[0])
        await assertEventually { self.store.engineHeads[self.list] == cues[0] }
        XCTAssertNil(state(cues[1]), "not loaded before")
        try await go()
        await assertEventually("cue 2's row shows the loaded mark") { self.state(cues[1]) == loc("cue.state.loaded") }
        XCTAssertEqual(state(cues[0]), loc("cue.state.running"))
        XCTAssertNil(state(cues[2]), "cue 3 is not auto-loaded")
    }

    func testWorkspaceSettingsNewCuesAutoLoadTicksANewCueAndLeavesExistingCues() async throws {
        let before = try await memos(1)
        let settings = wc.settingsWindow
        await wc.showSettings().value
        await assertEventually("the box shows the setting") { settings.autoLoadCheck.isEnabled }
        XCTAssertEqual(settings.autoLoadCheck.state, .off)
        settings.autoLoadCheck.performClick(nil)
        await assertEventually("the workspace takes it") {
            self.store.model?.settings["new_cues_auto_load"] == .bool(true)
        }
        XCTAssertEqual(settings.autoLoadCheck.state, .on)
        let made = await wc.editor.add(.memo, after: before)
        let new = try XCTUnwrap(made)
        await select([new])
        await assertEventually("the new cue's box is ticked") { self.inspector.autoLoadCheck.state == .on }
        await select(before)
        XCTAssertEqual(inspector.autoLoadCheck.state, .off, "the cue made before keeps its own")
        settings.window?.close()
    }

    /// A, B (disarmed, skipped), C in an auto-continue chain: GO runs A then C; B's row has the skip
    /// pattern, a plain disarmed row the stripe.
    func testADisarmedCueWithSkipIfDisarmedInAnAutoContinueChainIsPassedOverAndHasItsOwnPattern() async throws {
        let cues = try await tones(4, seconds: 5)
        guard case .success = await store.send(command: .setProperty(cues[0], .continueMode("auto_continue"))),
            case .success = await store.send(command: .setProperty(cues[1], .continueMode("auto_continue")))
        else { return XCTFail("chain") }
        await select([cues[1]])
        tick(inspector.armedCheck, false)
        tick(inspector.skipCheck, true)
        await select([cues[3]])
        tick(inspector.armedCheck, false)
        await assertEventually("B is skipped") {
            self.raw(cues[1], "skip_if_disarmed") == .bool(true) && self.raw(cues[3], "armed") == .bool(false)
        }
        XCTAssertEqual(try rowView(cues[1]).pattern, .skipped)
        XCTAssertEqual(try rowView(cues[3]).pattern, .disarmed, "a disarmed row is striped, not skipped")
        XCTAssertNil(try rowView(cues[0]).pattern)
        click(cues[0])
        await assertEventually { self.store.engineHeads[self.list] == cues[0] }
        try await go()
        try await play(0.2)
        await assertEventually("A and C run") {
            self.state(cues[0]) == loc("cue.state.running") && self.state(cues[2]) == loc("cue.state.running")
        }
        XCTAssertNil(state(cues[1]), "B does nothing at all")
        XCTAssertFalse(store.played.contains(cues[1]), "a skipped cue is never started")
    }

    func testTheSameCueArmedTheSkipBoxHasNoEffect() async throws {
        let cues = try await tones(3, seconds: 5)
        guard case .success = await store.send(command: .setProperty(cues[0], .continueMode("auto_continue")))
        else { return XCTFail("chain") }
        await select([cues[1]])
        tick(inspector.skipCheck, true)
        await assertEventually { self.raw(cues[1], "skip_if_disarmed") == .bool(true) }
        XCTAssertNil(try rowView(cues[1]).pattern, "armed: drawn as any armed cue")
        click(cues[0])
        await assertEventually { self.store.engineHeads[self.list] == cues[0] }
        try await go()
        await assertEventually("A's continue starts B") { self.state(cues[1]) == loc("cue.state.running") }
        XCTAssertNil(state(cues[2]))
    }

    func testTheColourControlOffersTheTwentyColoursAsSwatchesAndAPickTintsTheRow() async throws {
        let cues = try await memos(1)
        await select(cues)
        let items = inspector.colourPopup.itemArray.filter { !$0.isHidden }
        let keys = items.map { $0.representedObject as? String }
        XCTAssertEqual(keys.first, "none")
        let groups = keys.dropFirst().split(separator: nil).map { $0.compactMap { $0 } }
        XCTAssertEqual(groups, [CueKindStyle.basicColours, CueKindStyle.extendedColours], "eight basic, twelve more")
        XCTAssertTrue(items.filter { !$0.isSeparatorItem }.allSatisfy { $0.image != nil }, "each has its swatch")
        XCTAssertNil(try tint(cues[0]))
        for key in ["magenta", "navy"] {
            try pick(inspector.colourPopup, key)
            await assertEventually("the row takes \(key)") { (try? self.tint(cues[0])) == self.colour(key) }
            XCTAssertEqual(inspector.colourPopup.selectedItem?.representedObject as? String, key)
        }
    }

    /// Red with a second colour green: the row turns green once the cue has been started, red again
    /// after Reset All, after a Reset cue on it, and after the show is closed and opened again.
    func testASecondColourIsUnlockedAndPickedTheRowShowsItAfterTheFirstStartAndResetsBringBackTheFirst()
        async throws
    {
        let cues = try await memos(2)
        let cue = cues[0]
        await select([cue])
        try pick(inspector.colourPopup, "red")
        XCTAssertFalse(inspector.secondColourPopup.isEnabled, "locked: no second colour")
        let lock = inspector.secondColourCheck
        XCTAssertEqual(IconLookup.drawingName(of: lock.image), "colour-locked", "drawn as a closed lock")
        XCTAssertEqual(IconLookup.drawingName(of: lock.alternateImage), "colour-unlocked", "open once ticked")
        XCTAssertEqual(lock.title, "")
        XCTAssertEqual(lock.accessibilityLabel(), loc("inspector.secondColour"))
        tick(inspector.secondColourCheck, true)
        XCTAssertTrue(inspector.secondColourPopup.isEnabled, "unlocked")
        try pick(inspector.secondColourPopup, "green")
        await assertEventually { self.raw(cue, "second_color")?.stringValue == "green" }
        await select([cues[1]])  // the colour is drawn on a row that is not highlighted
        XCTAssertEqual(try tint(cue), colour("red"), "not started yet")

        func start() async throws {
            click(cue)
            await assertEventually { self.store.engineHeads[self.list] == cue }
            try await go()
            await select([cues[1]])
            await assertEventually("started: the second colour") { (try? self.tint(cue)) == self.colour("green") }
        }
        try await start()
        guard case .success = await store.transport(.resetAll) else { return XCTFail("reset all") }
        await assertEventually("Reset All: the first colour") { (try? self.tint(cue)) == self.colour("red") }

        try await start()
        await select([cue])
        let made = await wc.editor.add(.reset, after: [cue])
        let reset = try XCTUnwrap(made)
        await assertEventually { self.store.model?.cue(reset)?.raw["kind"]?["target"]?.stringValue == cue.raw }
        guard case .success = await store.transport(.start(cue: reset)) else { return XCTFail("reset cue") }
        try await play(0.1)
        await select([cues[1]])
        await assertEventually("a Reset cue on it: the first colour") { (try? self.tint(cue)) == self.colour("red") }

        try await start()
        let path = engine.folder.appendingPathComponent("second-colour-\(UUID().uuidString).openlab")
        guard case .success = await store.client.send({ .request(id: $0, .saveAs(path: path.path)) }) else {
            return XCTFail("save")
        }
        // Close and open again as File > Close and Open do; the file has just been saved, so a save
        // prompt (never a modal here) is answered Don't Save.
        let alerts = ScriptedAlerts()
        alerts.saveChoices = [.dontSave]
        app.alerts = alerts
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed)
        XCTAssertNil(app.windows[doc])
        await app.openWorkspace(url: path)
        XCTAssertEqual(alerts.errors, [])
        let reopened = try XCTUnwrap(app.windows.keys.first, "the show is open again")
        doc = reopened
        await assertEventually("the reopened list is drawn") { self.wc.cueList.node(cue) != nil }
        XCTAssertEqual(try tint(cue), colour("red"), "reopened: the first colour")
    }

    /// A new cue's hotkey is unticked with an empty field, on every path that makes a cue (the add menu and toolbar,
    /// dropped files); a pasted copy keeps the switch it was copied with.
    func testANewCueStoresItsHotkeyOffOnEveryCreationPath() async throws {
        let memo = try await memos(1)
        let dropped = try await tones(1)
        for id in memo + dropped {
            XCTAssertEqual(raw(id, "triggers")?["hotkey_enabled"], .bool(false), "a new cue's switch is off")
            XCTAssertEqual(raw(id, "triggers")?["hotkey"], .null)
        }
        await select(memo)
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .off)
        tick(inspector.hotkeyEnableCheck, true)
        await assertEventually { self.raw(memo[0], "triggers")?["hotkey_enabled"] == .bool(true) }
        await select(memo)
        let before = Set(wc.cueList.roots.map(\.id))
        _ = await wc.editor.copySelection(of: memo)
        await wc.editor.paste(after: memo)
        await assertEventually("the copy is added") { self.wc.cueList.roots.count == before.count + 1 }
        let copy = try XCTUnwrap(wc.cueList.roots.map(\.id).first { !before.contains($0) })
        XCTAssertEqual(raw(copy, "triggers")?["hotkey_enabled"], .bool(true), "a pasted copy keeps its source's switch")
    }

    func testRecordingAHotkeyTicksItsBoxClearUnticksItAndAnUntickedKeyIsKeptAndDoesNotFire() async throws {
        let cues = try await tones(3, seconds: 5)
        // Ticked first, then the key typed (QLab 5, manual p. 128): the key fires.
        await select([cues[2]])
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertTrue(inspector.hotkeyEnableCheck.isEnabled, "usable before there is a key")
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .off, "a new cue's hotkey is unticked, its field empty")
        XCTAssertEqual(inspector.hotkeyField.stringValue, "")
        tick(inspector.hotkeyEnableCheck, true)
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .on, "the tick stays while there is no key yet")
        await assertEventually { self.raw(cues[2], "triggers")?["hotkey_enabled"] == .bool(true) }
        XCTAssertTrue(inspector.record(KeyChord("j", [])))
        await assertEventually("J is set") { self.store.model?.cueHotkeys.map(\.cue) == [cues[2]] }
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .on)
        XCTAssertNil(app.handleKeyDown(try key("j", code: 38)), "J is a cue key")
        try await play(0.2)
        await assertEventually("J started the cue") { self.state(cues[2]) == loc("cue.state.running") }
        // Unticked, then a key typed: the key ticks the box (QLab 5 does), and it fires.
        await select([cues[0]])
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .off, "a new cue's trigger is off")
        XCTAssertEqual(raw(cues[0], "triggers")?["hotkey_enabled"], .bool(false), "a new cue stores it off")
        XCTAssertTrue(inspector.record(KeyChord("k", [])))
        await assertEventually("K is set and switched on") {
            self.raw(cues[0], "triggers")?["hotkey"] != .null
                && self.raw(cues[0], "triggers")?["hotkey_enabled"] == .bool(true)
        }
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .on, "recording the key ticked the box")
        XCTAssertEqual(inspector.hotkeyField.stringValue, "K")
        // Unticked: the key is kept, faint, and it does not fire.
        tick(inspector.hotkeyEnableCheck, false)
        await assertEventually { self.raw(cues[0], "triggers")?["hotkey_enabled"] == .bool(false) }
        XCTAssertEqual(inspector.hotkeyField.stringValue, "K", "the key is kept and shown")
        XCTAssertEqual(inspector.hotkeyField.textColor, .disabledControlTextColor, "drawn faint")
        let sentBefore = wire.sent.count
        XCTAssertNotNil(app.handleKeyDown(try key("k", code: 40)), "the key is not taken")
        try await play(0.2)
        XCTAssertFalse(wire.sent.dropFirst(sentBefore).contains { if case .hotkey = $0 { true } else { false } })
        XCTAssertNil(state(cues[0]), "the cue did not start")
        // Nor does it clash: another cue may take K, and then the first cannot be switched back on.
        await select([cues[1]])
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertTrue(inspector.record(KeyChord("k", [])), "no clash with a key that is off")
        await assertEventually { self.store.model?.cueHotkeys.map(\.cue) == [cues[1], cues[2]] }
        await select([cues[0]])
        inspector.hotkeyEnableCheck.performClick(nil)
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.hotkey.otherCue"))
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .off, "the box is put back")
        await sync()
        XCTAssertEqual(raw(cues[0], "triggers")?["hotkey_enabled"], .bool(false))
        // Clear takes the key away and unticks the box (QLab 5 does).
        await select([cues[1]])
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .on)
        inspector.hotkeyClear.performClick(nil)
        await assertEventually("K is cleared and switched off") {
            self.raw(cues[1], "triggers")?["hotkey"] == .null
                && self.raw(cues[1], "triggers")?["hotkey_enabled"] == .bool(false)
        }
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .off, "Clear unticked the box")
        XCTAssertEqual(inspector.hotkeyField.stringValue, "")
    }

    /// A and C in one group, B in another, A and B playing; C with "fade and stop others" over 2 s on
    /// its peers: GO on C fades A out and stops it, and B plays on. With "its list" B goes too.
    func testFadeAndStopOthersTickedWith2SAndPeersFadesTheOtherCuesAtItsLevelAndCuesInOtherGroupsPlayOn()
        async throws
    {
        var groups: [ModelID] = []
        for _ in 0..<2 {
            // Nothing selected: a new group made with cues selected would wrap them.
            let made = await wc.editor.add(.group, after: [])
            groups.append(try XCTUnwrap(made))
        }
        await assertEventually { groups.allSatisfy { self.wc.cueList.node($0) != nil } }
        let ac = try await tones(2, parent: groups[0])
        let inner = try await tones(1, parent: groups[1])
        for g in groups { wc.cueList.outlineView.expandItem(wc.cueList.node(g)) }  // their rows are drawn
        let (a, b, c) = (ac[0], inner[0], ac[1])
        for id in [a, b] {
            guard case .success = await store.transport(.start(cue: id)) else { return XCTFail("start") }
        }
        try await play(0.3)
        await assertEventually("A and B play") {
            self.state(a) == loc("cue.state.running") && self.state(b) == loc("cue.state.running")
        }
        await select([c])
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertFalse(inspector.fadeOthersTimeField.isEnabled, "off: its time is drawn off")
        tick(inspector.fadeOthersCheck, true)
        await assertEventually { InspectorEdit.fadeOthers(self.store.model!.cue(c)!).enabled }
        try typeIn(inspector.fadeOthersTimeField, "2")
        await assertEventually("2 s, peers") {
            let f = InspectorEdit.fadeOthers(self.store.model!.cue(c)!)
            return f.duration == 2 && f.scope == "peers"
        }
        let loud = try await peak(a)
        XCTAssertGreaterThan(loud, 0.01, "A is heard")
        click(c)
        await assertEventually { self.store.engineHeads[self.list] == c }
        try await go()
        try await play(0.9)
        let halfway = try await peak(a)
        XCTAssertLessThan(halfway, loud * 0.9, "A fades")
        XCTAssertGreaterThan(halfway, 0.0001, "over the 2 s, not at once")
        try await play(1.2)
        await assertEventually("A stopped") { self.state(a) == nil }
        XCTAssertEqual(state(b), loc("cue.state.running"), "B in the other group plays on")
        // Its list: B goes too.
        guard case .success = await store.transport(.stop(cue: c, fadeOut: nil)) else { return XCTFail("stop") }
        try await play(0.1)
        await select([c])  // GO moved the selection on
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        choose(inspector.fadeOthersScopePopup, at: 1)
        await assertEventually { InspectorEdit.fadeOthers(self.store.model!.cue(c)!).scope == "list" }
        guard case .success = await store.transport(.start(cue: c)) else { return XCTFail("start C") }
        try await play(2.3)
        await assertEventually("its list: B stops") { self.state(b) == nil }
        XCTAssertEqual(state(c), loc("cue.state.running"), "never the cue itself")
    }

    private func choose(_ popup: NSPopUpButton, at index: Int) {
        popup.selectItem(at: index)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
    }

    /// A plays; D ducks the others by -12 dB over 1 s: A is a quarter as loud while D runs and comes
    /// back when D ends. A positive number reads "boost" as soon as it is typed; with a pre-wait the
    /// duck waits for it.
    func testDuckOthersTickedWithMinus12DbOver1SLowersTheOtherAudioCuesWhileItRunsAndBoostIsLabelled()
        async throws
    {
        let cues = try await tones(1)
        let ducker = try await tones(1, seconds: 3)
        let (a, d) = (cues[0], ducker[0])
        guard case .success = await store.transport(.start(cue: a)) else { return XCTFail("start A") }
        try await play(0.3)
        let full = try await peak(a)
        XCTAssertGreaterThan(full, 0.01)
        await select([d])
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertEqual(inspector.duckDbField.stringValue, "-12", "the default")
        XCTAssertEqual(inspector.duckCheck.title, loc("inspector.duckOthers"))
        tick(inspector.duckCheck, true)
        await assertEventually { InspectorEdit.duckOthers(self.store.model!.cue(d)!).enabled }
        guard case .success = await store.transport(.start(cue: d)) else { return XCTFail("start D") }
        try await play(1.2)
        let ducked = try await peak(a)
        XCTAssertEqual(Double(ducked / full), 0.25, accuracy: 0.05, "12 dB down")
        try await play(3)  // D ends; the others come back over the same second
        await assertEventually("D ended") { self.state(d) == nil }
        try await play(1.2)
        let back = try await peak(a)
        XCTAssertEqual(Double(back / full), 1, accuracy: 0.05, "back to where it was")

        // A positive number: the label says boost while it is typed, and the boost is kept.
        try typeIn(inspector.duckDbField, "+6", enter: false)
        XCTAssertEqual(inspector.duckCheck.title, loc("inspector.boostOthers"), "relabelled before it is committed")
        try typeIn(inspector.duckDbField, "+6")
        await assertEventually { InspectorEdit.duckOthers(self.store.model!.cue(d)!).db == 6 }
        XCTAssertEqual(inspector.duckCheck.title, loc("inspector.boostOthers"))
        try typeIn(inspector.duckDbField, "-12")
        await assertEventually { InspectorEdit.duckOthers(self.store.model!.cue(d)!).db == -12 }
        XCTAssertEqual(inspector.duckCheck.title, loc("inspector.duckOthers"))

        // With a pre-wait the duck starts after it.
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        try typeIn(inspector.preWaitField, "1")
        await assertEventually { self.raw(d, "pre_wait")?.doubleValue == 1 }
        guard case .success = await store.transport(.start(cue: d)) else { return XCTFail("start D again") }
        try await play(0.3)
        let waiting = try await peak(a)
        XCTAssertEqual(Double(waiting / full), 1, accuracy: 0.05, "nothing during the pre-wait")
        try await play(1.6)
        let after = try await peak(a)
        XCTAssertEqual(Double(after / full), 0.25, accuracy: 0.05, "ducked after the pre-wait")
    }

    func testPanicDuringADuckFadesEverythingAndNoDuckedLevelIsLeftOnTheNextRun() async throws {
        let cues = try await tones(1)
        let ducker = try await tones(1)
        let (a, d) = (cues[0], ducker[0])
        await select([d])
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        tick(inspector.duckCheck, true)
        await assertEventually { InspectorEdit.duckOthers(self.store.model!.cue(d)!).enabled }
        guard case .success = await store.transport(.start(cue: a)) else { return XCTFail("start A") }
        try await play(0.3)
        let full = try await peak(a)
        guard case .success = await store.transport(.start(cue: d)) else { return XCTFail("start D") }
        try await play(1.2)
        // Esc, as the key monitor takes it.
        _ = app.handleKeyDown(try key("\u{1B}", code: 53))
        await assertEventually("everything stops") {
            try? await self.play(0.5)
            return self.state(a) == nil && self.state(d) == nil
        }
        guard case .success = await store.transport(.start(cue: a)) else { return XCTFail("start A again") }
        try await play(0.3)
        let again = try await peak(a)
        XCTAssertEqual(Double(again / full), 1, accuracy: 0.05, "no duck left behind")
    }

    /// The Triggers tab holds the hotkey, its box, the time-of-day and timecode triggers' times and
    /// the others' controls: no OSC address field.
    func testThePerCueOscAddressFieldIsGoneFromTheTriggersTab() async throws {
        let cues = try await memos(1)
        await select(cues)
        let tab = try XCTUnwrap(inspector.tabItems["triggers"]?.view)
        func fields(_ v: NSView) -> [NSTextField] {
            ((v as? NSTextField).map { $0.isEditable || $0 is HotkeyRecorder ? [$0] : [] } ?? [])
                + v.subviews.flatMap(fields)
        }
        XCTAssertEqual(
            Set(fields(tab).map { $0.accessibilityIdentifier() }),
            [
                AX.inspectorHotkey, AX.inspectorWallClockTime, "inspector-fade-others-time",
                "inspector-midi-trigger-byte1", "inspector-midi-trigger-byte2",
                "inspector-duck-others-db", "inspector-duck-others-time", "inspector-timecode-trigger-time",
            ])
    }

    /// The playhead put on a skipped cue (QLab 5.6.5, measured): its row keeps the playhead mark and
    /// the masthead names it; GO starts nothing and moves the playhead to the next cue that is
    /// there; the next GO starts that one.
    func testThePlayheadRestsOnASkippedCueGoStartsNothingAndMovesThePlayheadToTheNextCue() async throws {
        let cues = try await tones(3, seconds: 5)
        await select([cues[1]])
        tick(inspector.armedCheck, false)
        tick(inspector.skipCheck, true)
        await assertEventually { self.raw(cues[1], "skip_if_disarmed") == .bool(true) }
        click(cues[1])
        await assertEventually("the playhead is on the skipped cue") { self.store.engineHeads[self.list] == cues[1] }
        XCTAssertEqual(mark(cues[1], 0), loc("cue.playhead"), "the mark stays where the engine has it")
        func standby(_ id: ModelID) throws -> String {
            let cue = try XCTUnwrap(store.model?.cue(id))
            return [cue.number, store.model?.listName(cue)].compactMap { $0 }.joined(separator: " \u{00B7} ")
        }
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standby(cues[1]), "the cue the playhead is on")
        try await go()
        await assertEventually("the playhead moved on") { self.store.engineHeads[self.list] == cues[2] }
        try await play(0.2)
        XCTAssertNil(state(cues[1]))
        XCTAssertNil(state(cues[2]), "that GO started nothing")
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standby(cues[2]))
        try await go()
        await assertEventually("the next GO starts it") { self.state(cues[2]) == loc("cue.state.running") }
    }

    /// Several cues: a box sets each one, and a scope or time changes only that part of each cue's
    /// own setting.
    func testSeveralCuesTheBoxesAndOthersControlsSetEachCuesOwnValue() async throws {
        let cues = try await memos(2)
        for (id, time) in zip(cues, [1.0, 4.0]) {
            guard
                case .success = await store.send(
                    command: .setProperty(
                        id, .fadeAndStopOthers(enabled: id == cues[1], scope: "peers", duration: time)))
            else { return XCTFail("setup") }
        }
        // Both cues hold K, switched off, beside a third with no key, on: the box is mixed, and on
        // for all would give two cues one key, so it is refused for all.
        let k = KeyChord("k", []).hotkeyJSON
        for id in cues {
            guard case .success = await store.send(command: .setProperty(id, .triggers(hotkey: k, enabled: false)))
            else { return XCTFail("switch") }
        }
        let third = try await memos(1)
        // The third has no key but its box is ticked (ticked first, the key typed after).
        guard case .success = await store.send(command: .setProperty(third[0], .triggers(hotkey: nil, enabled: true)))
        else { return XCTFail("switch") }
        await select(cues + third)
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .mixed)
        inspector.hotkeyEnableCheck.performClick(nil)
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.hotkey.otherCue"), "refused for all")
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .mixed, "the box is put back")
        await sync()
        XCTAssertEqual(cues.map { raw($0, "triggers")?["hotkey_enabled"] }, [.bool(false), .bool(false)])
        // The second cue's key cleared and its switch on: the switches now differ, with no clash.
        guard case .success = await store.send(command: .setProperty(cues[1], .triggers(hotkey: nil, enabled: true)))
        else { return XCTFail("switch") }
        // Shown first alone, the first cue leaves the fade-out time field off; with both shown it is on.
        await select([cues[0]])
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        XCTAssertFalse(inspector.fadeOthersTimeField.isEnabled)
        await select(cues)
        XCTAssertEqual(inspector.fadeOthersCheck.state, .mixed)
        XCTAssertTrue(inspector.fadeOthersTimeField.isEnabled)
        XCTAssertEqual(
            inspector.fadeOthersTimeField.placeholderString, loc("inspector.mixed"), "the hint on a field that is on")
        // The hotkey switches differ: mixed, and a click turns every cue's on.
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .mixed)
        XCTAssertTrue(inspector.hotkeyEnableCheck.isEnabled)
        inspector.hotkeyEnableCheck.performClick(nil)
        await assertEventually("both switches on") {
            cues.allSatisfy { self.raw($0, "triggers")?["hotkey_enabled"] != .bool(false) }
        }
        // One undo puts both back: the click was one step.
        await wc.editor.undo()
        await assertEventually("one undo restores both") {
            cues.map { self.raw($0, "triggers")?["hotkey_enabled"] } == [.bool(false), .bool(true)]
        }
        await select(cues)
        XCTAssertEqual(inspector.hotkeyEnableCheck.state, .mixed)
        inspector.hotkeyEnableCheck.performClick(nil)
        await assertEventually("on again") {
            cues.allSatisfy { self.raw($0, "triggers")?["hotkey_enabled"] != .bool(false) }
        }
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        XCTAssertEqual(inspector.autoLoadCheck.state, .off)
        tick(inspector.autoLoadCheck, true)
        tick(inspector.skipCheck, true)
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        choose(inspector.fadeOthersScopePopup, at: 2)
        await assertEventually("each cue took the box and the scope") {
            cues.allSatisfy {
                self.raw($0, "auto_load") == .bool(true) && self.raw($0, "skip_if_disarmed") == .bool(true)
                    && InspectorEdit.fadeOthers(self.store.model!.cue($0)!).scope == "all"
            }
        }
        let after = cues.compactMap { store.model?.cue($0) }.map(InspectorEdit.fadeOthers)
        XCTAssertEqual(after.map(\.duration), [1, 4], "each keeps its own time")
        XCTAssertEqual(after.map(\.enabled), [false, true], "and its own box")
    }
}

/// The wall-clock trigger's flows (#784), on the real engine's stepped virtual device: its clock reads
/// 2026-01-01 00:00:00 (a Thursday) plus the device time the test plays, in UTC, so a time of a few
/// seconds past midnight is reached by playing that long.
extension PlayheadFlowTests {
    private var wallInspector: InspectorViewController { wc.inspector }

    private func waits(_ count: Int) async throws -> [ModelID] {
        var ids: [ModelID] = []
        for _ in 0..<count {
            let made = await wc.editor.add(.wait, after: ids.last.map { [$0] })
            ids.append(try XCTUnwrap(made, "wait added"))
        }
        for id in ids {
            guard case .success = await store.send(command: .setProperty(id, .duration(600))) else {
                throw TestEngineError.refused("duration")
            }
        }
        await assertEventually("the rows are drawn") { ids.allSatisfy { self.wc.cueList.node($0) != nil } }
        return ids
    }

    private func showTriggers(_ ids: [ModelID]) async {
        wc.cueList.selectAsUser(ids)
        await assertEventually("the inspector shows them") { self.wallInspector.selection == ids }
        wallInspector.tabView.selectTabViewItem(withIdentifier: "triggers")
    }

    private func typeTime(_ text: String) throws {
        let field = wallInspector.wallClockField
        XCTAssertTrue(field.isEnabled)
        XCTAssertFalse(field.isHiddenOrHasHiddenAncestor || field.window == nil, "the field is on screen")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
        if field.currentEditor() == nil { field.selectText(nil) }
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
        editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
    }

    private func clock(_ id: ModelID) -> WallClockTrigger {
        WallClockTrigger(json: store.model?.cue(id)?.raw["triggers"]?["wall_clock"])
    }

    private func rowState(_ id: ModelID) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard let cell = ov.view(atColumn: col, row: ov.row(forItem: node), makeIfNecessary: true) as? CueCell,
            !cell.images[1].isHidden
        else { return nil }
        return cell.images[1].accessibilityLabel()
    }

    /// A day chosen from the days menu, as the operator picks it.
    private func chooseDay(_ day: Int) throws {
        let popup = wallInspector.wallClockDaysPopup
        let item = try XCTUnwrap(popup.itemArray.dropFirst().first { $0.representedObject as? Int == day })
        popup.select(item)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
    }

    /// Flow: a cue selected, Triggers tab: the box, the time, the clock and the days button are there,
    /// the box off, every day.
    func testACueSelectedTriggersTabAWallClockControlIsPresentAndOffByDefault() async throws {
        let ids = try await waits(1)
        await showTriggers(ids)
        let i = wallInspector
        for c in [i.wallClockCheck, i.wallClockField, i.wallClockFormatPopup, i.wallClockDaysPopup] as [NSControl] {
            XCTAssertFalse(c.isHiddenOrHasHiddenAncestor, "\(c) is on the tab")
            XCTAssertTrue(c.isEnabled)
        }
        XCTAssertEqual(i.wallClockCheck.state, .off)
        XCTAssertEqual(i.wallClockField.stringValue, "00:00:00")
        XCTAssertEqual(i.wallClockField.textColor, .disabledControlTextColor, "drawn faint while off")
        XCTAssertEqual(i.wallClockFormatPopup.titleOfSelectedItem, loc("inspector.wallClock.format.24h"))
        XCTAssertEqual(
            i.wallClockDaysPopup.titleOfSelectedItem ?? i.wallClockDaysPopup.title,
            loc("inspector.wallClock.everyDay"))
        XCTAssertNil(store.model?.cue(ids[0])?.raw["triggers"]?["wall_clock"], "a new cue stores none: off")
    }

    func testSeveralCuesTimeOfDayIsFaintWhileNoneOfThemHasItOn() async throws {
        let ids = try await waits(2)
        await showTriggers(ids)
        XCTAssertEqual(wallInspector.wallClockCheck.state, .off)
        XCTAssertEqual(wallInspector.wallClockField.textColor, .disabledControlTextColor)
        wallInspector.wallClockCheck.performClick(nil)
        await assertEventually { ids.allSatisfy { self.clock($0).enabled } }
        await assertEventually { self.wallInspector.wallClockField.textColor == .controlTextColor }
    }

    /// Flow: the trigger enabled for a time one minute ahead: at that second the cue starts as GO
    /// would and the row shows it running; it is not started again in that second or after.
    func testEnableItForATimeOneMinuteAheadTheCueStartsAtThatSecondAndOnlyOnce() async throws {
        let ids = try await waits(2)
        await showTriggers([ids[1]])
        try typeTime("1:00")
        await assertEventually("the time is stored") { self.clock(ids[1]).minutes == 1 }
        wallInspector.wallClockCheck.performClick(nil)
        await assertEventually("the trigger is on") { self.clock(ids[1]).enabled }
        let playhead = store.playheads[list]
        try await play(59.5)
        XCTAssertNil(rowState(ids[1]), "not before its second")
        try await play(0.6)
        await assertEventually("the row shows it running") { self.rowState(ids[1]) == loc("cue.state.running") }
        XCTAssertNil(rowState(ids[0]), "the other cue is left alone")
        XCTAssertEqual(store.playheads[list], playhead, "the playhead does not move")
        // A second on it still runs (the engine's tests count its one voice).
        try await play(1)
        XCTAssertEqual(rowState(ids[1]), loc("cue.state.running"))
    }

    /// Flow: days limited to other days: at the time the cue does not start; on a chosen day it does.
    /// The virtual clock's day is a Thursday.
    func testDayOfWeekLimitedToOtherDaysTheCueDoesNotStartOnAChosenDayItDoes() async throws {
        let ids = try await waits(2)
        for id in ids {
            await showTriggers([id])
            try typeTime("0:30")
            await assertEventually { self.clock(id).seconds == 30 }
            wallInspector.wallClockCheck.performClick(nil)
            await assertEventually { self.clock(id).enabled }
        }
        // The first fires on Thursdays only; the second on every day but Thursday.
        await showTriggers([ids[0]])
        for day in [0, 1, 2, 3, 5, 6] {
            try chooseDay(day)
            await assertEventually("\(day) off") { !self.clock(ids[0]).days.contains(day) }
        }
        XCTAssertEqual(
            wallInspector.wallClockDaysPopup.itemArray.first?.title, loc("inspector.wallClock.short.thursday"))
        // Its last day cannot be unticked.
        try chooseDay(4)
        XCTAssertEqual(wallInspector.messageLabel.stringValue, loc("inspector.wallClock.lastDay"))
        await showTriggers([ids[1]])
        try chooseDay(4)
        await assertEventually("Thursday off") { self.clock(ids[1]).days == [0, 1, 2, 3, 5, 6] }
        try await play(31)
        await assertEventually("the Thursday cue runs") { self.rowState(ids[0]) == loc("cue.state.running") }
        XCTAssertNil(rowState(ids[1]), "the cue for other days did not start")
    }

    /// Flow: 10:30 typed is ten minutes thirty seconds past midnight: the field shows 00:10:30 and
    /// keeps it when the cue is shown again. A time out of range is refused and the field put back.
    func testTimeTypedAs1030IsReadAs001030AndTheInspectorKeepsItAfterReselecting() async throws {
        let ids = try await waits(2)
        await showTriggers([ids[0]])
        try typeTime("10:30")
        XCTAssertEqual(wallInspector.wallClockField.stringValue, "00:10:30", "shown as read at once")
        await assertEventually("stored") { self.clock(ids[0]).minutes == 10 && self.clock(ids[0]).seconds == 30 }
        await showTriggers([ids[1]])
        XCTAssertEqual(wallInspector.wallClockField.stringValue, "00:00:00")
        await showTriggers([ids[0]])
        XCTAssertEqual(wallInspector.wallClockField.stringValue, "00:10:30")
        try typeTime("25:00:00")
        XCTAssertEqual(wallInspector.messageLabel.stringValue, loc("inspector.invalid.wallClock"))
        XCTAssertEqual(wallInspector.wallClockField.stringValue, "00:10:30", "put back")
        // PM puts it in the afternoon, shown on the 12-hour clock; 24-hour shows 12:10:30.
        let pm = try XCTUnwrap(InspectorViewController.wallClockFormats.firstIndex(of: "pm"))
        wallInspector.wallClockFormatPopup.selectItem(at: pm)
        XCTAssertTrue(
            wallInspector.wallClockFormatPopup.sendAction(
                wallInspector.wallClockFormatPopup.action, to: wallInspector.wallClockFormatPopup.target))
        await assertEventually("afternoon") { self.clock(ids[0]).hours == 12 && self.clock(ids[0]).twelveHour }
        XCTAssertEqual(wallInspector.wallClockField.stringValue, "12:10:30")
        try typeTime("7:25:00")
        await assertEventually("7:25 PM") { self.clock(ids[0]).hours == 19 }
        XCTAssertEqual(wallInspector.wallClockField.stringValue, "7:25:00")
        wallInspector.wallClockFormatPopup.selectItem(at: 0)
        _ = wallInspector.wallClockFormatPopup.sendAction(
            wallInspector.wallClockFormatPopup.action, to: wallInspector.wallClockFormatPopup.target)
        await assertEventually { !self.clock(ids[0]).twelveHour }
        XCTAssertEqual(wallInspector.wallClockField.stringValue, "19:25:00")
    }

    /// Several cues: the box shows mixed and sets every cue; a typed time goes to each; one undo puts
    /// them back. Show Mode locks every wall-clock control, and the trigger still fires in it.
    func testSeveralCuesShowModeLocksAndUndoForTheWallClockTrigger() async throws {
        let ids = try await waits(2)
        await showTriggers([ids[0]])
        wallInspector.wallClockCheck.performClick(nil)
        await assertEventually { self.clock(ids[0]).enabled }
        await showTriggers(ids)
        XCTAssertEqual(wallInspector.wallClockCheck.state, .mixed)
        wallInspector.wallClockCheck.performClick(nil)
        await assertEventually("both on") { ids.allSatisfy { self.clock($0).enabled } }
        try typeTime("0:20")
        await assertEventually("both at 00:00:20") { ids.allSatisfy { self.clock($0).seconds == 20 } }
        await wc.editor.undo()
        await assertEventually("one undo puts both back") { ids.allSatisfy { self.clock($0).seconds == 0 } }
        await wc.editor.redo()
        await assertEventually { ids.allSatisfy { self.clock($0).seconds == 20 } }
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        await showTriggers([ids[0]])
        for c in [
            wallInspector.wallClockCheck, wallInspector.wallClockField, wallInspector.wallClockFormatPopup,
            wallInspector.wallClockDaysPopup,
        ] as [NSControl] {
            XCTAssertFalse(c.isEnabled, "locked in Show Mode")
        }
        try await play(21)
        await assertEventually("fired in Show Mode") {
            ids.allSatisfy { self.rowState($0) == loc("cue.state.running") }
        }
        await wc.requestShowMode(false)
    }
}
