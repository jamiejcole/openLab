// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The rules of Paste Properties and of a levels edit made on several cues, without an engine.
@MainActor
final class PastePropertiesRuleTests: XCTestCase {
    private func cue(_ id: String, _ kind: JSONValue, _ extra: [String: JSONValue] = [:]) throws -> Cue {
        var raw = TestSnapshots.cueJSON(id: id, number: nil, name: "", kind: kind)
        for (k, v) in extra { raw.set(k, v) }
        return try Cue(json: raw)
    }

    private func audio(_ id: String, master: Double = 0, outputs: Int = 2) throws -> Cue {
        var kind = TestSnapshots.audioKind("a.wav")
        var levels = kind["levels"] ?? .object([:])
        levels.set("master_db", .double(master))
        levels.set(
            "outputs", .array(Array(repeating: .object(["db": .double(0), "mute": .bool(false)]), count: outputs)))
        kind.set("levels", levels)
        return try cue(id, kind)
    }

    private func fade(_ id: String) throws -> Cue {
        try cue(
            id,
            .object([
                "type": .string("fade"), "duration": .double(5), "curve": FadeCurveSpec().json,
                "levels": .object(["master_db": .double(-10), "output_db": .array([]), "crosspoints": .array([])]),
            ]))
    }

    func testCategoriesThatNotEveryCueTakesAreLeftOut() throws {
        let source = try audio("a")
        XCTAssertEqual(
            PasteProperty.offered(from: source, to: [try fade("f")]).map(\.category),
            [.basics, .triggers, .levels, .fade],
            "an Audio cue's levels and fade shape go to a Fade; its output patch is nothing a Fade has")
        let both = PasteProperty.offered(from: source, to: [try fade("f"), try audio("b")])
        XCTAssertEqual(
            both.map(\.category), [.basics, .triggers, .levels, .fade],
            "Levels are offered when both take them; Output only when every cue has a patch")
        XCTAssertFalse(both[0].properties.contains(.duration), "an Audio cue's duration is its file's")
        let fades = PasteProperty.offered(from: try fade("f"), to: [try fade("g")])
        XCTAssertEqual(
            fades.map(\.category), [.basics, .triggers, .levels, .geometry, .fade, .audioEffects, .videoEffects])
        XCTAssertEqual(fades[3].properties, [.fadeGeometry], "a Fade's picture values go to a Fade")
        XCTAssertTrue(fades[0].properties.contains(.duration))
    }

    /// A Fade takes an Audio cue's levels as the levels it fades to: main, each output and each routed
    /// crosspoint, no mutes, a silent crosspoint left out; the Fade keeps its other settings.
    func testAnAudioCuesLevelsBecomeAFadesLevels() throws {
        var kind = TestSnapshots.audioKind("a.wav")
        var levels = kind["levels"] ?? .object([:])
        levels.set("master_db", .double(-6))
        levels.set(
            "outputs",
            .array([
                .object(["db": .double(-3), "mute": .bool(true)]), .object(["db": .double(-9), "mute": .bool(false)]),
            ]))
        levels.set(
            "crosspoints",
            .array([
                .object(["input": .int(0), "output": .int(0), "db": .double(-1), "mute": .bool(true)]),
                .object(["input": .int(1), "output": .int(1), "db": .double(LevelText.silence), "mute": .bool(false)]),
            ]))
        kind.set("levels", levels)
        let source = try cue("a", kind)
        let target = try fade("f")
        let commands = PasteProperty.levels.commands(from: source, to: target)
        XCTAssertEqual(commands.count, 1)
        let first = try XCTUnwrap(commands.first).json
        XCTAssertEqual(first["id"]?.stringValue, target.id.raw)
        XCTAssertEqual(first["property"]?["type"]?.stringValue, "kind_fields")
        let sent = try XCTUnwrap(first["property"]?["value"]?["levels"], "\(first)")
        XCTAssertEqual(sent["master_db"]?.doubleValue, -6)
        XCTAssertEqual(sent["output_db"]?.arrayValue?.compactMap { $0.doubleValue }, [-3, -9])
        let points = try XCTUnwrap(sent["crosspoints"]?.arrayValue)
        XCTAssertEqual(points.count, 1, "a silent crosspoint is not listed")
        XCTAssertNil(points[0]["mute"], "a Fade's crosspoint has no mute")
        XCTAssertTrue(PasteProperty.levels.commands(from: try fade("g"), to: try audio("b")).isEmpty)
        XCTAssertTrue(
            PasteProperty.fadeGeometry.commands(from: try fade("g"), to: try fade("h")).isEmpty,
            "nothing to give when the source Fade holds no picture values")
        var withPicture = try fade("p").raw["kind"] ?? .null
        withPicture.set("geometry", .object(["fade_opacity": .bool(true), "opacity": .double(0.5)]))
        withPicture.set("path", .object(["on": .bool(false)]))
        let geometry = PasteProperty.fadeGeometry.commands(from: try cue("p", withPicture), to: try fade("h"))
        XCTAssertEqual(geometry.count, 2, "the picture values and the path go over whole")
    }

    func testPresetsToggleOnlyTheirVisibleBoxes() {
        let visible: Set<PasteProperty> = [.name, .colour, .levels]
        XCTAssertEqual(PastePreset.audioLevels.toggled([], visible: visible, previous: []), [.levels])
        XCTAssertEqual(PastePreset.audioLevels.toggled([.levels, .name], visible: visible, previous: []), [.name])
        XCTAssertEqual(
            PastePreset.audioLevelsAndPatch.toggled([.name], visible: visible, previous: []), [.name, .levels],
            "the patch is not shown: only the levels toggle")
        XCTAssertEqual(PastePreset.videoGeometry.toggled([.name], visible: visible, previous: []), [.name])
        XCTAssertEqual(PastePreset.all.toggled([.name], visible: visible, previous: []), visible)
        XCTAssertEqual(PastePreset.clear.toggled(visible, visible: visible, previous: []), [])
        XCTAssertEqual(
            PastePreset.previous.toggled([], visible: visible, previous: [.colour, .outputPatch]), [.colour],
            "a previous box that is not shown is left out")
        XCTAssertEqual(PastePreset.previous.toggled([.name], visible: visible, previous: []), [.name])
    }

    func testCommandsSetEachTickedPropertyOnTheCuesThatCanTakeIt() throws {
        let source = try cue(
            "s", TestSnapshots.audioKind("a.wav"), ["color": .string("red"), "flagged": .bool(true)])
        let commands = PasteProperty.commands(
            [.colour, .levels], from: source, to: [try audio("b", master: -6), try fade("f")])
        let shapes = commands.map { ($0.json["id"]?.stringValue, $0.json["property"]?["type"]?.stringValue) }
        XCTAssertEqual(shapes.map(\.0), ["b", "b", "f", "f"])
        XCTAssertEqual(shapes.map(\.1), ["color", "kind_fields", "color", "kind_fields"], "the Fade takes levels too")
        XCTAssertTrue(PasteProperty.commands([], from: source, to: [try audio("b")]).isEmpty)
    }

    /// Levels pasted onto a cue with fewer outputs fill the outputs it has: nothing it lacks is written.
    func testPastedLevelsFitTheCuesOwnOutputs() throws {
        var from = try XCTUnwrap(LevelSet(kind: try audio("a", master: -3, outputs: 4).raw["kind"] ?? .null))
        from.set(.output(3), db: -9)
        from.set(.cross(input: 0, output: 3), db: -2)
        from.set(.cross(input: 0, output: 1), db: -4)
        from.gangs = [[1, 3]]
        let to = try XCTUnwrap(LevelSet(kind: try audio("b", outputs: 2).raw["kind"] ?? .null))
        let pasted = from.pasted(onto: to)
        XCTAssertEqual(pasted.master, -3)
        XCTAssertEqual(pasted.outputs.count, 2)
        XCTAssertEqual(
            Set(pasted.crosspoints.keys), [.init(input: 0, output: 1), .init(input: 0, output: 3)],
            "the whole routing, a route to an output the cue lacks too")
        XCTAssertEqual(pasted.gangs, [[1]])
    }

    /// Trims sit outside every change to a cue's levels (QLab 5 manual pp. 183-184): pasted levels
    /// bring the copied cue's levels and input levels and leave the cue's own trims as they were.
    func testPastedLevelsLeaveTheCuesOwnTrims() throws {
        var source = try audio("a", master: -3).raw["kind"] ?? .null
        var levels = source["levels"] ?? .object([:])
        levels.set("input_db", .array([.double(-2)]))
        levels.set("trim_db", .double(-8))
        source.set("levels", levels)
        var target = try audio("b").raw["kind"] ?? .null
        var own = target["levels"] ?? .object([:])
        own.set("trim_db", .double(-4))
        own.set("output_trim_db", .array([.double(0), .double(-2)]))
        target.set("levels", own)
        let commands = PasteProperty.levels.commands(from: try cue("a", source), to: try cue("b", target))
        let sent = try XCTUnwrap(commands.first?.json["property"]?["value"]?["levels"])
        XCTAssertEqual(sent["master_db"]?.doubleValue, -3)
        XCTAssertEqual(sent["input_db"]?.arrayValue?.compactMap(\.doubleValue), [-2])
        XCTAssertEqual(sent["trim_db"]?.doubleValue, -4, "the cue keeps its own main trim")
        XCTAssertEqual(sent["output_trim_db"]?.arrayValue?.compactMap(\.doubleValue), [0, -2])
    }

    /// Routing this app cannot hold travels with a paste; a level moved on several cues leaves each
    /// cue's own alone, and Set All Silent drops it as it replaces the matrix.
    func testRoutingTheAppCannotReadTravelsWithAPasteAndStaysOnALevelEdit() throws {
        var kind = try audio("a").raw["kind"] ?? .null
        var levels = kind["levels"] ?? .object([:])
        let far: JSONValue = .object(["input": .int(70), "output": .int(0), "db": .double(-3), "mute": .bool(false)])
        levels.set("crosspoints", .array([far]))
        kind.set("levels", levels)
        let from = try XCTUnwrap(LevelSet(kind: kind))
        XCTAssertEqual(from.unread, [far])
        let to = try XCTUnwrap(LevelSet(kind: try audio("b").raw["kind"] ?? .null))
        XCTAssertEqual(from.pasted(onto: to).unread, [far], "a paste copies the whole routing")
        var shown = to
        shown.set(.master, db: -6)
        XCTAssertEqual(from.taking(.level(.master), from: shown, limits: VolumeLimits()).unread, [far])
        XCTAssertEqual(from.taking(.silenceAll, from: shown, limits: VolumeLimits()).unread, [])
    }

    /// A level changed across several cues sets that level on each and leaves the others as each had them.
    func testABatchLevelEditSetsOnlyWhatItChanged() throws {
        let base = try XCTUnwrap(LevelSet(kind: try audio("a").raw["kind"] ?? .null))
        var other = base
        other.set(.output(1), db: -12)
        other.master = -20
        var edited = base
        edited.set(.output(0), db: -3)
        let result = other.taking(.level(.output(0)), from: edited, limits: VolumeLimits())
        XCTAssertEqual(result.db(.output(0)), -3)
        XCTAssertEqual(result.db(.output(1)), -12, "an output the edit did not touch keeps the cue's own")
        XCTAssertEqual(result.master, -20)
        XCTAssertEqual(
            LevelSet.mixedSlots([base, other], inputs: 1, outputs: 2), [.master, .output(1)])
    }

    /// An output the first cue lacks, set on several cues: the shown levels grow to it, and no cue
    /// takes the outputs that growth added (they were silencing every other output of a wider cue).
    func testAnOutputSetOnSeveralCuesWritesThatOutputAlone() throws {
        let narrow = try XCTUnwrap(LevelSet(kind: try audio("a", outputs: 2).raw["kind"] ?? .null))
        let wide = try XCTUnwrap(LevelSet(kind: try audio("b", outputs: 8).raw["kind"] ?? .null))
        var shown = narrow
        shown.set(.output(5), db: -6)
        let result = wide.taking(.level(.output(5)), from: shown, limits: VolumeLimits())
        XCTAssertEqual(result.outputs.map(\.db), [0, 0, 0, 0, 0, -6, 0, 0])
        XCTAssertEqual(narrow.taking(.level(.output(5)), from: shown, limits: VolumeLimits()), narrow)
        // A cue whose patch has the output takes it though its levels do not name it yet.
        let onWidePatch = narrow.taking(.level(.output(5)), from: shown, limits: VolumeLimits(), outputs: 8)
        XCTAssertEqual(onWidePatch.outputs.map(\.db), [0, 0, -120, -120, -120, -6])
        XCTAssertEqual(narrow.taking(.level(.output(5)), from: shown, limits: VolumeLimits(), outputs: 5), narrow)
        // A mute there is kept the same way (#758); unmuting an output not listed changes nothing.
        var mutedShown = shown
        mutedShown.setMute(.output(5), true)
        let muted = narrow.taking(.mute(.output(5)), from: mutedShown, limits: VolumeLimits(), outputs: 8)
        XCTAssertEqual(muted.outputs.map(\.mute), [false, false, false, false, false, true])
        XCTAssertEqual(muted.outputs[5].db, -120, "muting keeps the level")
        XCTAssertEqual(narrow.taking(.mute(.output(5)), from: narrow, limits: VolumeLimits(), outputs: 8), narrow)
    }

    /// A ganged output moved on several cues moves each cue's own gang: a cue without that gang has
    /// only that output moved.
    func testAGangedOutputMovesOnlyEachCuesOwnGang() throws {
        var ganged = try XCTUnwrap(LevelSet(kind: try audio("a").raw["kind"] ?? .null))
        ganged.gangs = [[0, 1]]
        ganged.outputs = [LevelSet.Output(db: 0), LevelSet.Output(db: -10)]
        var plain = ganged
        plain.gangs = []
        plain.set(.output(0), db: -3)
        plain.set(.output(1), db: -3)
        var shown = ganged
        shown.set(.output(0), db: -5, drag: true)
        XCTAssertEqual(
            plain.taking(.level(.output(0)), from: shown, limits: VolumeLimits(), drag: true).outputs.map(\.db),
            [-5, -3])
        XCTAssertEqual(
            ganged.taking(.level(.output(0)), from: shown, limits: VolumeLimits(), drag: true).outputs.map(\.db),
            [-5, -15])
    }

    /// What is remembered is exactly the set applied, whichever properties that sheet offered.
    func testTheRememberedSetIsExactlyTheLastApplied() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "paste-\(UUID().uuidString)"))
        PastePropertiesSheet.remember([.levels, .colour], in: defaults)
        PastePropertiesSheet.remember([.name], in: defaults)
        XCTAssertEqual(PastePropertiesSheet.remembered(defaults), [.name])
    }
}

/// Several cues edited in the inspector and Paste Properties, in a workspace window on the real engine
/// (the issue's workspace: Audio cue 1 "intro", Audio cue 2, Fade cue 3 fading cue 1).
extension PlayheadFlowTests {
    private var inspector: InspectorViewController { wc.inspector }

    private func raw(_ id: ModelID, _ key: String) -> JSONValue? { store.model?.cue(id)?.raw[key] }

    private func master(_ id: ModelID) -> Double? {
        store.model?.cue(id)?.raw["kind"]?["levels"]?["master_db"]?.doubleValue
    }

    private func tabIDs() -> [String] { inspector.tabView.tabViewItems.compactMap { $0.identifier as? String } }

    /// A workspace to paste in: a private pasteboard and remembered ticks of its own.
    private func pasteWorkspace() async throws {
        try await editWorkspace()
        let board = NSPasteboard.withUniqueName()
        wc.editor.pasteboard = board
        wc.cueList.pasteboard = board
        wc.pasteDefaults = try XCTUnwrap(UserDefaults(suiteName: "paste-\(UUID().uuidString)"))
    }

    private func selectAll(_ ids: [ModelID]) async {
        wc.cueList.selectAsUser(ids)
        await assertEventually("the inspector shows them") { self.inspector.selection == ids }
    }

    private func setLevels(_ id: ModelID, _ change: (inout LevelSet) -> Void) async throws {
        var set = try XCTUnwrap(LevelSet(kind: store.model?.cue(id)?.raw["kind"] ?? .null))
        change(&set)
        let levels = try XCTUnwrap(set.json(into: .object([:]))["levels"])
        guard case .success = await store.send(command: .setProperty(id, .kindFields(["levels": levels]))) else {
            return XCTFail("levels")
        }
    }

    private func send(_ command: Command) async {
        guard case .success = await store.send(command: command) else { return XCTFail("\(command)") }
    }

    /// Types `text` into an inspector field as the operator does (a click into it, the keys, Return).
    private func typeInto(_ field: NSTextField, _ text: String) throws {
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
        try type(text)
        try pressReturn()
    }

    private var delegate: AppDelegate {
        let d = AppDelegate()
        d.appController = app
        return d
    }

    private func pasteItem() throws -> NSMenuItem {
        try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items).first {
                $0.action == #selector(AppDelegate.pasteCueProperties(_:))
            })
    }

    private func rowMenuItem(on id: ModelID) throws -> NSMenuItem {
        let menu = NSMenu()
        wc.cueList.prepareRowMenu(menu, row: wc.cueList.outlineView.row(forItem: wc.cueList.node(id)))
        return try XCTUnwrap(menu.items.first { $0.title == loc("menu.edit.pasteProperties") })
    }

    private var sheet: PastePropertiesSheet? { wc.pasteSheet }

    private func outputs(_ id: ModelID) -> [Double?] {
        LevelSet(kind: store.model?.cue(id)?.raw["kind"] ?? .null)?.outputs.map(\.db) ?? []
    }

    /// Types `text` in level `slot` of the Levels tab, as a double-click on its box and the keys do.
    private func typeLevel(_ slot: LevelSet.Slot, _ text: String) throws {
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        let levels = inspector.audioLevels
        levels.select(slot)
        levels.beginTyping(slot)
        try type(text)
        try pressReturn()
    }

    /// Edit > Paste Properties, as the menu bar runs it: validated, then chosen.
    private func chooseFromEditMenu() async throws {
        let item = try pasteItem()
        XCTAssertTrue(delegate.validateMenuItem(item), "the item is on")
        delegate.pasteCueProperties(item)
        await assertEventually("the sheet is up") { self.wc.window?.attachedSheet != nil }
    }

    /// A key pressed while the sheet is the key window, as the app takes it: the key monitor, then the
    /// window's key equivalents, then the window.
    private func pressInSheet(_ chars: String, code: UInt16) throws {
        let window = try XCTUnwrap(wc.window?.attachedSheet)
        app.keyWindow = { window }
        defer { app.keyWindow = { [unowned self] in app.windows[doc]?.window } }
        let event = try key(chars, code: code, windowNumber: window.windowNumber)
        guard let passed = app.handleKeyDown(event) else { return }
        if !window.performKeyEquivalent(with: passed) { window.sendEvent(passed) }
    }

    private func tick(_ property: PasteProperty) throws {
        let box = try XCTUnwrap(sheet?.propertyChecks[property], "\(property) is listed")
        if box.state != .on { box.performClick(nil) }
    }

    // MARK: The issue's flows

    func testTwoAudioCuesAreSelectedTheInspectorShowsTheTabsThatHoldBatchEditableFieldsAndMixedValuesAsMixed()
        async throws
    {
        try await pasteWorkspace()
        await send(.setProperty(cues[1], .preWait(1.5)))
        await send(.setProperty(cues[1], .color("red")))
        await send(.setProperty(cues[0], .flagged(true)))
        try await setLevels(cues[1]) { $0.master = -10 }
        await sync()
        await selectAll([cues[0], cues[1]])
        XCTAssertTrue(inspector.emptyLabel.isHidden, "the inspector stays live")
        XCTAssertEqual(
            tabIDs(), ["basics", "triggers", "io", "timeLoopsBatch", "levels"],
            "Time & Loops shows the play count alone")
        XCTAssertEqual(inspector.nameField.stringValue, "")
        XCTAssertEqual(inspector.nameField.placeholderString, loc("inspector.mixed"), "intro and the file name")
        XCTAssertEqual(inspector.preWaitField.stringValue, "")
        XCTAssertEqual(inspector.preWaitField.placeholderString, loc("inspector.mixed"))
        XCTAssertEqual(inspector.postWaitField.stringValue, CueTime.precise(0), "the same on both")
        XCTAssertEqual(inspector.colourPopup.titleOfSelectedItem, loc("inspector.mixed"))
        XCTAssertEqual(inspector.continuePopup.titleOfSelectedItem, loc("inspector.continue.do_not_continue"))
        XCTAssertEqual(inspector.flaggedCheck.state, .mixed)
        XCTAssertEqual(inspector.armedCheck.state, .on)
        XCTAssertFalse(inspector.numberField.isEnabled, "a number names one cue")
        XCTAssertFalse(inspector.hotkeyField.isEnabled)
        for off in [inspector.numberField, inspector.hotkeyField] as [NSTextField] {
            XCTAssertEqual(off.alphaValue, InspectorViewController.offAlpha, "an empty field that is off is dimmed")
        }
        XCTAssertEqual(inspector.nameField.alphaValue, 1)
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        let levels = inspector.audioLevels
        XCTAssertEqual(levels.matrix.mixed, [.master], "only the main level differs")
        levels.select(.master)
        XCTAssertEqual(levels.levelField.stringValue, "", "a mixed level shows no value")
        levels.select(.output(0))
        XCTAssertEqual(levels.levelField.stringValue, "0.0")
        XCTAssertNil(levels.meter.source, "no one cue's meter")
        XCTAssertTrue(try XCTUnwrap(levels.faders.first).isMixed, "the main fader shows no position")
        XCTAssertFalse(levels.faders[1].isMixed, "output 1 is the same on both")
        // One cue again: everything is that cue's.
        await selectAll([cues[1]])
        XCTAssertEqual(inspector.preWaitField.stringValue, CueTime.precise(1.5))
        XCTAssertTrue(inspector.numberField.isEnabled)
        XCTAssertEqual(inspector.numberField.alphaValue, 1)
        XCTAssertEqual(levels.matrix.mixed, [])
        XCTAssertFalse(inspector.flaggedCheck.allowsMixedState)
    }

    /// Two Audio cues with different files show Mixed where the I/O tab's path would be, with the path
    /// field gone and the show-in-Finder button off; one cue again shows its path.
    func testSeveralAudioCuesWithDifferentFilesShowMixedOnTheIOTab() async throws {
        try await pasteWorkspace()
        await selectAll([cues[0], cues[1]])  // a.wav and b.wav
        inspector.tabView.selectTabViewItem(withIdentifier: "io")
        let io = inspector.videoIO
        XCTAssertFalse(io.filePath.box.isHidden, "the field box stays and holds the note")
        XCTAssertNil(io.filePath.url)
        XCTAssertEqual(io.filePath.pathItems.map(\.title), [loc("inspector.mixed")])
        XCTAssertFalse(io.revealButton.isEnabled)
        XCTAssertFalse(io.clearButton.isEnabled)
        await selectAll([cues[1]])
        XCTAssertNotNil(io.filePath.url)
        XCTAssertEqual(io.filePath.pathItems.last?.title, "b.wav")
    }

    func testAnAudioCueAndAFadeCueAreSelectedOnlyBasicsAndTriggersAreShown() async throws {
        try await pasteWorkspace()
        await selectAll([cues[0], fade])
        XCTAssertEqual(tabIDs(), ["basics", "triggers"])
        XCTAssertFalse(inspector.durationField.isEnabled, "an Audio cue's duration is its file's")
        XCTAssertFalse(inspector.targetField.isEnabled, "a file and a cue target are not one field")
        XCTAssertNil(inspector.kindIcon.image, "two kinds")
        await selectAll([cues[0], cues[1], fade])
        XCTAssertEqual(tabIDs(), ["basics", "triggers"])
    }

    func testAValueTypedInASharedFieldIsTakenByEverySelectedCueInOneUndoStep() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[1]) { $0.set(.output(0), db: -12) }
        await sync()
        await selectAll([cues[0], cues[1]])
        try typeInto(inspector.preWaitField, "2")
        await assertEventually("both wait") {
            [self.cues[0], self.cues[1]].allSatisfy { self.raw($0, "pre_wait")?.doubleValue == 2 }
        }
        XCTAssertEqual(inspector.preWaitField.stringValue, CueTime.precise(2))
        await wc.editor.undo()
        await assertEventually("one undo takes both back") {
            [self.cues[0], self.cues[1]].allSatisfy { (self.raw($0, "pre_wait")?.doubleValue ?? 0) == 0 }
        }
        try typeInto(inspector.nameField, "music")
        await assertEventually("both named") {
            [self.cues[0], self.cues[1]].allSatisfy { self.raw($0, "name")?.stringValue == "music" }
        }
        // A click on a mixed tick box sets it on every cue.
        await send(.setProperty(cues[0], .flagged(true)))
        await assertEventually { self.inspector.flaggedCheck.state == .mixed }
        inspector.flaggedCheck.performClick(nil)
        await assertEventually("both flagged") {
            [self.cues[0], self.cues[1]].allSatisfy { self.raw($0, "flagged") == .bool(true) }
        }
        // A level typed sets that level on both; each keeps its other levels.
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        let levels = inspector.audioLevels
        levels.select(.master)
        levels.beginTyping(.master)
        try type("6")
        try pressReturn()
        await assertEventually("both at -6") { [self.cues[0], self.cues[1]].allSatisfy { self.master($0) == -6 } }
        let outputs = { (id: ModelID) in LevelSet(kind: self.store.model?.cue(id)?.raw["kind"] ?? .null)?.db(.output(0))
        }
        XCTAssertEqual(outputs(cues[1]), -12, "cue 2's own output level is kept")
        XCTAssertEqual(outputs(cues[0]), 0)
        XCTAssertEqual(levels.matrix.mixed, [.output(0)])
        await wc.editor.undo()
        await assertEventually("one undo") { [self.cues[0], self.cues[1]].allSatisfy { self.master($0) == 0 } }
        XCTAssertEqual(goes(), 0, "Return fired no GO")
    }

    /// Cues with different output counts: an output only the wider cue has is set on it alone, and its
    /// other outputs keep their levels (they were silenced, and heard so at once on a playing cue).
    func testAnOutputLevelSetOnCuesWithDifferentOutputCountsLeavesTheirOtherOutputs() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[1]) { set in
            set.outputs = Array(repeating: LevelSet.Output(db: 0), count: 8)
        }
        await assertEventually("cue 2 has 8 outputs") { self.outputs(self.cues[1]).count == 8 }
        await selectAll([cues[0], cues[1]])
        try typeLevel(.output(5), "6")
        await assertEventually("output 6 of cue 2 is at -6") { self.outputs(self.cues[1])[5] == -6 }
        XCTAssertEqual(outputs(cues[1]), [0, 0, 0, 0, 0, -6, 0, 0], "no other output changed")
        XCTAssertEqual(outputs(cues[0]), [0, 0], "cue 1 has no output 6")
        await wc.editor.undo()
        await assertEventually("one undo") { self.outputs(self.cues[1]) == Array(repeating: 0, count: 8) }
    }

    /// Several cues on a 128-output patch selected → the Levels tab shows its 128 columns, as for one
    /// of them, though their own levels name 2; a level typed on output 100 is set on each.
    func testSeveralCuesOnA128OutputPatchSelectedTheLevelsTabShows128Columns() async throws {
        try await pasteWorkspace()
        let patch = try XCTUnwrap(store.model?.patches.first?.id)
        // The count the patch editor sends.
        await send(.setPatchOutputCount(patch, 128))
        await assertEventually("the patch has 128 outputs") {
            self.store.model?.patches.first?.raw["outputs"]?.arrayValue?.count == 128
        }
        XCTAssertEqual(outputs(cues[0]).count, 2, "the cue's own levels name 2 outputs")
        await selectAll([cues[0], cues[1]])
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        let p = inspector.audioLevels
        XCTAssertEqual(p.matrix.outputCount, 128)
        XCTAssertEqual(p.faders.count, 129, "the main fader and one per output")
        XCTAssertEqual(p.matrix.columnLabel(127), "128")
        try typeLevel(.output(99), "20")
        await assertEventually("output 100 of each cue is at -20") {
            self.cues.prefix(2).allSatisfy { self.outputs($0).count == 100 && self.outputs($0)[99] == -20 }
        }
        XCTAssertEqual(p.levelField.stringValue, "-20.0", "the box shows the level")
        await wc.editor.undo()
        await assertEventually("one undo") { self.cues.prefix(2).allSatisfy { self.outputs($0).count == 2 } }
    }

    /// Cues ganged differently: no gang is drawn or can be set, and a ganged output moved moves each
    /// cue's own gang only.
    func testGangsThatDifferAreNotDrawnAndAMovedOutputMovesEachCuesOwnGang() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[0]) { set in
            set.gangs = [[0, 1]]
            set.outputs = [LevelSet.Output(db: 0), LevelSet.Output(db: -10)]
        }
        try await setLevels(cues[1]) { set in
            set.outputs = [LevelSet.Output(db: -3), LevelSet.Output(db: -3)]
        }
        await sync()
        await selectAll([cues[0], cues[1]])
        let levels = inspector.audioLevels
        XCTAssertTrue(levels.matrix.hidesGangs)
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        levels.select(.output(0))
        XCTAssertFalse(levels.gangsButton.isEnabled, "a gang cannot be set while they differ")
        try typeLevel(.output(0), "5")
        await assertEventually("both outputs 1 at -5") {
            self.outputs(self.cues[0]).first == -5 && self.outputs(self.cues[1]).first == -5
        }
        XCTAssertEqual(outputs(cues[0]), [-5, -15], "cue 1's gang moved with it")
        XCTAssertEqual(outputs(cues[1]), [-5, -3], "cue 2 has no gang: its output 2 stays")
        XCTAssertEqual(store.model?.cue(cues[1])?.raw["kind"]?["levels"]?["gangs"]?.arrayValue?.count ?? 0, 0)
        // Ganged alike: the gang is drawn and can be set again.
        try await setLevels(cues[1]) { $0.gangs = [[0, 1]] }
        await assertEventually("ganged alike") { !levels.matrix.hidesGangs }
        levels.select(.output(0))
        XCTAssertTrue(levels.gangsButton.isEnabled)
    }

    /// Notes typed with several cues selected and refused (over the engine's bound) are offered back,
    /// as one cue's are, not dropped.
    func testNotesTypedForSeveralCuesAndRefusedAreOffered() async throws {
        try await pasteWorkspace()
        var offered: [String] = []
        inspector.onNotesNotSaved = { _, text, _ in offered.append(text) }
        await selectAll([cues[0], cues[1]])
        let big = String(repeating: "x", count: 70 * 1024)
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(inspector.notesView))
        inspector.notesView.string = big
        inspector.textDidChange(Notification(name: NSText.didChangeNotification, object: inspector.notesView))
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await assertEventually("the text is offered") { offered == [big] }
        XCTAssertEqual(raw(cues[0], "notes")?.stringValue ?? "", "", "nothing was saved")
    }

    /// Keys pressed in the sheet are the sheet's: a cue hotkey on Return, on a letter or on Space
    /// fires no cue, and Space fires no GO. Return applies the paste.
    func testKeysInTheSheetFireNoCueHotkeyAndReturnApplies() async throws {
        try await pasteWorkspace()
        for (chars, code) in [("\r", UInt16(36)), ("k", UInt16(40)), (" ", UInt16(49))] {
            let chord = try XCTUnwrap(KeyChord(event: try key(chars, code: code)))
            let target = try XCTUnwrap(store.model?.cue(cues[1]))
            await send(InspectorEdit.setTriggers(target, hotkey: .some(chord.hotkeyJSON)))
            await sync()
            _ = await wc.editor.copySelection(of: [cues[0]])
            await selectAll([fade])
            try await chooseFromEditMenu()
            try tick(.colour)
            let hotkeys = wire.sent.filter { if case .hotkey = $0 { return true } else { return false } }.count
            if chars == "\r" {
                try pressInSheet(chars, code: code)
                await assertEventually("Return applied the paste") { self.wc.window?.attachedSheet == nil }
            } else {
                try pressInSheet(chars, code: code)
                XCTAssertNotNil(wc.window?.attachedSheet, "\(chars.debugDescription) stays with the sheet")
                sheet?.cancel()
                await assertEventually { self.wc.window?.attachedSheet == nil }
            }
            await sync()
            try await play(0.2)
            XCTAssertEqual(
                wire.sent.filter { if case .hotkey = $0 { return true } else { return false } }.count, hotkeys,
                "no hotkey for \(chars.debugDescription)")
            XCTAssertNotEqual(store.cueStates[cues[1]]?.state, .running, "cue 2 was not started")
            XCTAssertEqual(goes(), 0)
            await send(.setProperty(fade, .color("none")))
        }
    }

    /// A level action whose result the first cue already has still reaches the other cues: a mixed
    /// main level typed as the first cue's value, Set All Silent with the first cue silent, Set
    /// Default Levels with the first cue at its defaults.
    func testALevelActionTheFirstCueAlreadyHasStillReachesTheOtherSelectedCues() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[1]) { $0.master = -10 }
        await sync()
        await selectAll([cues[0], cues[1]])
        try typeLevel(.master, "0")
        await assertEventually("cue 2 takes 0") { self.master(self.cues[1]) == 0 }
        let levels = inspector.audioLevels
        try await setLevels(cues[0]) { $0.silenceAll() }
        try await setLevels(cues[1]) { $0.master = -10 }
        await assertEventually { levels.matrix.mixed.contains(.master) }
        levels.silentButton.performClick(nil)
        await assertEventually("Set All Silent silences cue 2") { self.master(self.cues[1]) == LevelText.silence }
        try await setLevels(cues[0]) { $0.setDefaults() }
        try await setLevels(cues[1]) { $0.master = -10 }
        await assertEventually { levels.matrix.mixed.contains(.master) }
        levels.defaultButton.performClick(nil)
        await assertEventually("Set Default Levels reaches cue 2") { self.master(self.cues[1]) == 0 }
    }

    /// QLab 5, manual p. 154: the arrow keys move through the list and Space ticks or clears the row,
    /// whatever the system's keyboard setting (no box needs the focus). Return applies.
    func testTheSheetIsDrivenByTheArrowKeysSpaceAndReturn() async throws {
        try await pasteWorkspace()
        await send(.setProperty(cues[0], .color("red")))
        await sync()
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        let sheet = try XCTUnwrap(self.sheet)
        let down = String(UnicodeScalar(UInt16(NSDownArrowFunctionKey)).map(Character.init) ?? " ")
        let up = String(UnicodeScalar(UInt16(NSUpArrowFunctionKey)).map(Character.init) ?? " ")
        XCTAssertEqual(sheet.highlighted, 0)
        XCTAssertTrue(sheet.rows[0].isHighlighted, "the first row is highlighted")
        try pressInSheet(down, code: 125)
        XCTAssertEqual(sheet.highlighted, 1)
        XCTAssertTrue(sheet.rows[1].isHighlighted)
        XCTAssertFalse(sheet.rows[0].isHighlighted)
        try pressInSheet(" ", code: 49)
        XCTAssertEqual(sheet.ticked, [.name], "Space ticks the highlighted property")
        try pressInSheet(up, code: 126)
        try pressInSheet(" ", code: 49)
        XCTAssertEqual(sheet.ticked, Set(PasteProperty.Category.basics.properties.filter { $0 != .duration }))
        try pressInSheet(" ", code: 49)
        XCTAssertTrue(sheet.ticked.isEmpty, "Space on a full category clears it")
        for _ in 0..<6 { try pressInSheet(down, code: 125) }
        XCTAssertEqual(sheet.rows[sheet.highlighted].box, sheet.propertyChecks[.colour])
        try pressInSheet(" ", code: 49)
        try pressInSheet("\r", code: 36)
        await assertEventually("Return applied") { self.raw(self.cues[1], "color")?.stringValue == "red" }
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertEqual(goes(), 0, "Space and Return fired no GO")
    }

    /// A copied cue with a very long name: the sheet's title is one line and the list keeps its height,
    /// at the least window size.
    func testALongCopiedNameKeepsTheSheetsTitleToOneLine() async throws {
        try await pasteWorkspace()
        wc.window?.setContentSize(NSSize(width: 800, height: 500))
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        let short = try XCTUnwrap(sheet)
        short.window.contentView?.layoutSubtreeIfNeeded()
        let listHeight = short.listScroll.frame.height
        let lineHeight = short.titleLabel.frame.height
        short.cancel()
        await send(.setProperty(cues[0], .name(String(repeating: "\u{00E9}", count: 512))))  // 1024 bytes
        await sync()
        _ = await wc.editor.copySelection(of: [cues[0]])
        try await chooseFromEditMenu()
        let long = try XCTUnwrap(sheet)
        long.window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(long.titleLabel.frame.height, lineHeight, accuracy: 0.5, "one line")
        XCTAssertEqual(long.listScroll.frame.height, listHeight, accuracy: 0.5, "the list keeps its height")
        XCTAssertLessThanOrEqual(long.titleLabel.frame.maxX, try XCTUnwrap(long.window.contentView).bounds.maxX)
        XCTAssertLessThan(long.titleLabel.stringValue.count, 120, "the name is cut")
        long.cancel()
    }

    /// A Fade copied onto a Fade and an Audio cue lists more rows than the sheet holds: the list scrolls,
    /// its scroller shown.
    func testAListLongerThanTheSheetShowsItsScroller() async throws {
        try await pasteWorkspace()
        _ = await wc.editor.copySelection(of: [fade])
        let more = await wc.editor.add(.fade, after: [fade])
        let second = try XCTUnwrap(more)
        await selectAll([cues[1], second])
        try await chooseFromEditMenu()
        let s = try XCTUnwrap(sheet)
        s.window.contentView?.layoutSubtreeIfNeeded()
        s.listScroll.tile()
        let content = try XCTUnwrap(s.listScroll.documentView).frame.height
        XCTAssertGreaterThan(content, s.listScroll.contentView.bounds.height, "more rows than the sheet holds")
        XCTAssertEqual(s.listScroll.scrollerStyle, .legacy)
        XCTAssertFalse(try XCTUnwrap(s.listScroll.verticalScroller).isHidden, "the scroller shows")
        s.cancel()
    }

    /// Pasted levels carry the whole routing: a route to cue output 100 arrives on a cue whose patch
    /// has two outputs, and one undo takes it away again.
    func testPastedLevelsCarryARouteToOutput100() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[0]) { $0.set(.cross(input: 0, output: 99), db: -4) }
        func route(_ id: ModelID) -> Double? {
            LevelSet(kind: store.model?.cue(id)?.raw["kind"] ?? .null)?.crosspoints[.init(input: 0, output: 99)]?.db
        }
        await assertEventually("cue 1 routes to output 100") { route(self.cues[0]) == -4 }
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        try tick(.levels)
        try XCTUnwrap(sheet).applyButton.performClick(nil)
        await assertEventually("the route arrives") { route(self.cues[1]) == -4 }
        await wc.editor.undo()
        await assertEventually("one undo") { route(self.cues[1]) == nil }
    }

    /// Clicks in the sheet: a property box ticks it, a
    /// category box ticks its category, Cancel closes it with nothing changed, Paste applies.
    func testClicksInTheSheetTickBoxesCancelAndPaste() async throws {
        try await pasteWorkspace()
        await send(.setProperty(cues[0], .color("red")))
        await sync()
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1]])
        let sent = wire.commands.count
        try await chooseFromEditMenu()
        var s = try XCTUnwrap(sheet)
        try userClick(try XCTUnwrap(s.propertyChecks[.name]))
        XCTAssertEqual(s.ticked, [.name], "a click on a box ticks it")
        try userClick(try XCTUnwrap(s.categoryChecks[.triggers]))
        XCTAssertEqual(
            s.ticked, [.name, .fadeAndStopOthers, .duckOthers, .secondTrigger, .secondTriggerOnRelease, .wallClock],
            "a category box ticks its category")
        try userClick(s.cancelButton)
        await assertEventually("Cancel closed it") { self.wc.window?.attachedSheet == nil }
        await sync()
        XCTAssertEqual(wire.commands.count, sent, "nothing was sent")
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        try userClick(try XCTUnwrap(s.propertyChecks[.colour]))
        try userClick(s.applyButton)
        await assertEventually("Paste applied") { self.raw(self.cues[1], "color")?.stringValue == "red" }
        XCTAssertNil(wc.window?.attachedSheet)
    }

    /// Flow "Save, reopen, copy" (copy): Paste Cue Properties carries an Audio cue's rate and keep-pitch
    /// setting under Timing & Loops onto another Audio cue, one undo step; neither is offered for a Fade.
    func testPastePropertiesCarriesTheRateAndPitchWithTheTimeProperties() async throws {
        try await pasteWorkspace()
        await send(.setProperty(cues[0], .kindFields(["rate": .double(1.5), "preserve_pitch": .bool(true)])))
        await sync()
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        let s = try XCTUnwrap(sheet)
        let category = try XCTUnwrap(s.categoryChecks[.timeLoops], "a Timing & Loops category")
        category.scrollToVisible(category.bounds)  // below the categories in view
        try userClick(category)
        XCTAssertEqual(s.ticked, [.rate, .preservePitch])
        try userClick(s.applyButton)
        await assertEventually("both pasted") {
            self.raw(self.cues[1], "kind")?["rate"]?.doubleValue == 1.5
                && self.raw(self.cues[1], "kind")?["preserve_pitch"] == .bool(true)
        }
        await wc.editor.undo()
        await assertEventually("one undo takes both back") {
            PlaybackRate.of(self.raw(self.cues[1], "kind")?["rate"]) == 1
                && self.raw(self.cues[1], "kind")?["preserve_pitch"] != .bool(true)
        }
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([fade])
        try await chooseFromEditMenu()
        let onFade = try XCTUnwrap(sheet)
        XCTAssertNil(onFade.categoryChecks[.timeLoops], "a Fade has no rate of its own")
        try userClick(onFade.cancelButton)
    }

    /// QLab 5, manual p. 123: an edit made with the mouse in the list sets that cue alone.
    func testWithSeveralCuesSelectedAValueEditedByMouseInOneRowOfTheListChangesOnlyThatCue() async throws {
        try await pasteWorkspace()
        await selectAll([cues[0], cues[1]])
        try doubleClick(cues[1], "name")
        await assertEventually("the name opens") { self.wc.cueList.editingCell?.id == self.cues[1] }
        try type("solo")
        try pressReturn()
        await assertEventually("cue 2 is renamed") { self.cell(self.cues[1], "name") == "solo" }
        XCTAssertEqual(raw(cues[0], "name")?.stringValue, "intro", "the other selected cue is not")
        XCTAssertEqual(cell(cues[0], "name"), "intro")
    }

    func testACueIsCopiedOtherCuesAreSelectedAndPastePropertiesListsPropertiesByCategory() async throws {
        try await pasteWorkspace()
        let copied = await wc.editor.copySelection(of: [cues[0]])
        XCTAssertTrue(copied)
        // The shortcut is the Edit menu item's key.
        let item = try pasteItem()
        XCTAssertEqual(item.keyEquivalent, "V", "Shift-Command-V")
        XCTAssertEqual(item.keyEquivalentModifierMask, .command)
        await selectAll([cues[1], fade])
        try await chooseFromEditMenu()
        XCTAssertEqual(
            Set(try XCTUnwrap(sheet).categoryChecks.keys), [.basics, .triggers, .levels, .fade],
            "the Fade has no output patch, so a selection with it is not offered Output; both take a fade shape")
        XCTAssertNotNil(sheet?.propertyChecks[.integratedFade], "the Audio cue's fade shape")
        XCTAssertNotNil(sheet?.propertyChecks[.name])
        XCTAssertNil(sheet?.propertyChecks[.duration], "an Audio cue's duration is not pasted")
        XCTAssertTrue(
            sheet?.titleLabel.stringValue.contains("1 \u{00B7} intro") == true, sheet?.titleLabel.stringValue ?? "")
        sheet?.cancel()
        await assertEventually { self.wc.window?.attachedSheet == nil }
        // From the row menu, onto the Fade alone: its levels and fade shape but no output patch are listed.
        await selectAll([fade])
        let row = try rowMenuItem(on: fade)
        XCTAssertTrue(row.isEnabled)
        _ = row.target?.perform(row.action, with: row)
        await assertEventually("the sheet is up") { self.wc.window?.attachedSheet != nil }
        XCTAssertEqual(Set(try XCTUnwrap(sheet).categoryChecks.keys), [.basics, .triggers, .levels, .fade])
        sheet?.cancel()
    }

    func testApplyOrEnterSetsTheTickedPropertiesOnEveryCueInOneUndoStepCancelOrEscChangesNothing() async throws {
        try await pasteWorkspace()
        await send(.setProperty(cues[0], .color("red")))
        try await setLevels(cues[0]) { $0.master = -6 }
        await sync()
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1], fade])
        try await chooseFromEditMenu()
        XCTAssertNotNil(sheet?.propertyChecks[.levels], "a Fade takes an Audio cue's levels")
        try tick(.colour)
        try pressInSheet("\r", code: 36)
        await assertEventually("both red") {
            self.raw(self.cues[1], "color")?.stringValue == "red" && self.raw(self.fade, "color")?.stringValue == "red"
        }
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertEqual(raw(cues[1], "name")?.stringValue ?? "", "", "the name was not ticked")
        XCTAssertNotEqual(master(fade), -6, "the levels were not ticked")
        await wc.editor.undo()
        await assertEventually("one undo") {
            self.raw(self.cues[1], "color")?.stringValue == "none"
                && self.raw(self.fade, "color")?.stringValue == "none"
        }
        // Onto Audio cues alone the levels are offered and pasted.
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        try tick(.levels)
        try pressInSheet("\r", code: 36)
        await assertEventually("cue 2 at -6") { self.master(self.cues[1]) == -6 }
        // Enter (the keypad's) applies too.
        try await chooseFromEditMenu()
        try tick(.colour)
        try pressInSheet("\u{3}", code: 76)
        await assertEventually("Enter applied") { self.raw(self.cues[1], "color")?.stringValue == "red" }
        // Esc and Cancel change nothing.
        let sent = wire.commands.count
        try await chooseFromEditMenu()
        try tick(.name)
        try pressInSheet("\u{1B}", code: 53)
        await assertEventually("Esc closed it") { self.wc.window?.attachedSheet == nil }
        try await chooseFromEditMenu()
        try tick(.name)
        try XCTUnwrap(sheet).cancelButton.performClick(nil)
        await assertEventually("Cancel closed it") { self.wc.window?.attachedSheet == nil }
        await sync()
        XCTAssertEqual(wire.commands.count, sent, "nothing was sent")
        XCTAssertEqual(raw(cues[1], "name")?.stringValue ?? "", "")
        // Space in the sheet is the sheet's, never GO.
        try await chooseFromEditMenu()
        try pressInSheet(" ", code: 49)
        XCTAssertEqual(goes(), 0)
        sheet?.cancel()
    }

    func testNothingCopiedOrTheClipboardHoldsNoCueTheMenuItemIsDisabled() async throws {
        try await pasteWorkspace()
        await selectAll([cues[1]])
        let item = try pasteItem()
        XCTAssertFalse(delegate.validateMenuItem(item), "nothing copied")
        XCTAssertFalse(try rowMenuItem(on: cues[1]).isEnabled)
        wc.editor.pasteboard.clearContents()
        wc.editor.pasteboard.setString("intro", forType: .string)
        XCTAssertFalse(delegate.validateMenuItem(item), "text is not a cue")
        wc.editor.pasteboard.clearContents()
        wc.editor.pasteboard.setString(#"{"version":1,"cues":[{"id":"x"}]}"#, forType: CueEditor.pasteType)
        XCTAssertFalse(delegate.validateMenuItem(item), "a damaged copy is no cue")
        _ = await wc.editor.copySelection(of: [cues[0]])
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertTrue(try rowMenuItem(on: cues[1]).isEnabled)
        await selectAll([])
        XCTAssertFalse(delegate.validateMenuItem(item), "no cue to paste onto")
    }

    /// The pasted levels reach a playing cue as a level edit does: it plays on, at the new level.
    func testOneOfTheSelectedCuesIsPlayingThePastedLevelsAreHeardOnItAtOnce() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[0]) { $0.master = LevelText.silence }
        await sync()
        _ = await wc.editor.copySelection(of: [cues[0]])
        // A file long enough to still be playing when the paste lands (the shared one lasts a second).
        let long = try XCTUnwrap(try tempFiles(["long.txt"]).first).deletingLastPathComponent()
            .appendingPathComponent("long.wav")
        try writeWAV(long, seconds: 30)
        await send(.setProperty(cues[1], .media(CueEditor.mediaPath(long))))
        try await play(0)
        await selectAll([cues[1]])
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        guard case .success = await store.transport(.start(cue: cues[1])) else { return XCTFail("start") }
        func peak() async throws -> Float {
            store.meters.reset()
            var loudest: Float = 0
            for _ in 0..<3 {
                try await play(0.1)
                store.meters.tick(0)
                loudest = max(loudest, store.meters.level(.cue(cues[1]), channel: 0))
            }
            return loudest
        }
        try await play(0.3)
        let before = try await peak()
        XCTAssertGreaterThan(before, 0.05, "cue 2 is heard")
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        try tick(.levels)
        try XCTUnwrap(sheet).applyButton.performClick(nil)
        await assertEventually("cue 2's main level is pasted") { self.master(self.cues[1]) == LevelText.silence }
        await selectAll([cues[1]])
        try await play(0.1)  // the change ramps in over a few blocks
        let after = try await peak()
        XCTAssertLessThan(after, 0.001, "silent at once")
        XCTAssertEqual(store.cueStates[cues[1]]?.state, .running, "it plays on")
    }

    func testShowModeTheInspectorIsNotShownAndTheMenuItemIsDisabled() async throws {
        try await pasteWorkspace()
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1], fade])
        let item = try pasteItem()
        XCTAssertTrue(delegate.validateMenuItem(item))
        // A sheet up when Show Mode comes is closed with nothing pasted.
        try await chooseFromEditMenu()
        try tick(.name)
        let sent = wire.commands.count
        wc.setShowMode(true)
        await assertEventually("Show Mode") { self.wc.isShowMode }
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertFalse(wc.isVisible(.inspector), "the inspector is not shown")
        XCTAssertFalse(delegate.validateMenuItem(item))
        XCTAssertFalse(try rowMenuItem(on: cues[1]).isEnabled)
        wc.promptPasteProperties(onto: [cues[1]])
        XCTAssertNil(wc.window?.attachedSheet, "no sheet in Show Mode")
        await wc.editor.pasteProperties([.name], from: try XCTUnwrap(wc.editor.clipboardCue), onto: [cues[1]])
        await sync()
        XCTAssertEqual(wire.commands.count, sent, "nothing was sent")
    }
    // MARK: Presets (the issue's flows)

    private func pressPresetKey(_ key: String) throws {
        let codes: [String: UInt16] = ["a": 0, "c": 8, "p": 35, "1": 18, "2": 19, "3": 20, "4": 21, "5": 23]
        try pressInSheet(key, code: try XCTUnwrap(codes[key]))
    }

    /// Opens the sheet for cue 2 with cue 1 copied.
    private func openSheetOnAudio() async throws -> PastePropertiesSheet {
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        return try XCTUnwrap(sheet)
    }

    private func closeSheet() async {
        sheet?.cancel()
        await assertEventually("the sheet closed") { self.wc.window?.attachedSheet == nil }
    }

    private func chooseDefault(_ preset: PastePreset, in s: PastePropertiesSheet) throws {
        s.defaultPopup.selectItem(at: try XCTUnwrap(PastePreset.allCases.firstIndex(of: preset)))
        _ = s.defaultPopup.sendAction(s.defaultPopup.action, to: s.defaultPopup.target)
    }

    func testPresetsListIsThere() async throws {
        try await pasteWorkspace()
        let s = try await openSheetOnAudio()
        XCTAssertEqual(
            PastePreset.allCases.map(\.key), ["a", "c", "p", "1", "2", "3", "4", "5"],
            "toggle all, clear, previous, 1 to 5")
        for preset in PastePreset.allCases {
            let row = try XCTUnwrap(s.presetRows[preset], "\(preset)")
            XCTAssertEqual(row.accessibilityIdentifier(), "paste-preset-\(preset.key)")
            XCTAssertFalse(try XCTUnwrap(row.accessibilityLabel()).isEmpty)
        }
        XCTAssertEqual(s.defaultPopup.itemTitles, PastePreset.allCases.map { loc($0.titleKey) })
        XCTAssertEqual(s.defaultPopup.titleOfSelectedItem, loc("paste.preset.clear"), "first run: clear")
        XCTAssertTrue(s.ticked.isEmpty)
        XCTAssertFalse(s.categoryChecks.isEmpty, "the property list is still on the left")
        await closeSheet()
    }

    func testAPresetKeyTogglesItsBoxes() async throws {
        try await pasteWorkspace()
        let s = try await openSheetOnAudio()
        try pressPresetKey("4")
        XCTAssertEqual(s.ticked, [.levels], "every audio-level box")
        XCTAssertEqual(s.categoryChecks[.levels]?.state, .on)
        try pressPresetKey("4")
        XCTAssertTrue(s.ticked.isEmpty, "again clears them")
        XCTAssertEqual(s.categoryChecks[.levels]?.state, .off)
        try pressPresetKey("a")
        XCTAssertEqual(s.ticked, s.visible, "every box")
        try pressPresetKey("c")
        XCTAssertTrue(s.ticked.isEmpty)
        // Hand ticks stay unless the preset touches them; Space and the mouse still work.
        try tick(.colour)
        try pressPresetKey("5")
        XCTAssertEqual(s.ticked, [.colour, .outputPatch])
        try pressPresetKey("1")
        XCTAssertEqual(s.ticked, [.colour, .outputPatch, .levels], "the preset ticks what is missing")
        try pressPresetKey("1")
        XCTAssertEqual(s.ticked, [.colour], "and clears its own when all were ticked")
        try pressInSheet(" ", code: 49)
        XCTAssertNotEqual(s.ticked, [.colour], "Space still ticks the highlighted row")
        try userClick(try XCTUnwrap(s.propertyChecks[.flagged]))
        XCTAssertTrue(s.ticked.contains(.flagged), "so does the mouse")
        await closeSheet()
    }

    func testClickingAPresetRowDoesTheSameAsItsKey() async throws {
        try await pasteWorkspace()
        let s = try await openSheetOnAudio()
        let row = try XCTUnwrap(s.presetRows[.audioLevels])
        let window = try XCTUnwrap(wc.window?.attachedSheet)
        func press() throws {
            let down = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: .leftMouseDown, location: row.convert(NSPoint(x: 30, y: 10), to: nil),
                    modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber, context: nil,
                    eventNumber: 0, clickCount: 1, pressure: 1))
            row.mouseDown(with: down)
        }
        try press()
        XCTAssertEqual(s.ticked, [.levels], "a click on the row ticks its boxes")
        try press()
        XCTAssertTrue(s.ticked.isEmpty, "clicking again clears them")
        // A key typed while a text control of the sheet holds the focus is text, not a preset.
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 50, height: 20))
        window.contentView?.addSubview(field)
        XCTAssertTrue(window.makeFirstResponder(field))
        XCTAssertTrue(window.firstResponder is NSText)
        XCTAssertNil(PasteSheetWindow.key(try key("4", code: 21, windowNumber: window.windowNumber)))
        field.removeFromSuperview()
        await closeSheet()
    }

    func testPresetsOnlyTouchWhatTheSheetShows() async throws {
        try await pasteWorkspace()
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([fade])
        try await chooseFromEditMenu()
        let s = try XCTUnwrap(sheet)
        XCTAssertNil(s.propertyChecks[.outputPatch], "a Fade has no output patch")
        try pressPresetKey("a")
        XCTAssertEqual(s.ticked, s.visible)
        try pressPresetKey("c")
        let sent = wire.commands.count
        try pressPresetKey("2")
        try pressPresetKey("5")
        XCTAssertTrue(s.ticked.isEmpty, "presets whose boxes are all hidden tick nothing, and show no error")
        XCTAssertEqual(wire.commands.count, sent)
        try pressPresetKey("a")
        try pressInSheet("\r", code: 36)
        await assertEventually("applied to the visible properties") { self.wc.window?.attachedSheet == nil }
    }

    /// Flow 4: an Audio cue copied, a Fade and an Audio cue selected: Output is not offered (a Fade has no
    /// patch), preset 5 ticks nothing and Apply pastes no patch.
    func testACategoryNotEverySelectedCueTakesIsHiddenAndNeverPasted() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[1]) { $0.master = -10 }
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1], fade])
        try await chooseFromEditMenu()
        let s = try XCTUnwrap(sheet)
        XCTAssertNil(s.propertyChecks[.outputPatch], "the Fade cannot take an output patch")
        XCTAssertNotNil(s.propertyChecks[.colour], "Basics are still offered")
        try pressPresetKey("5")
        XCTAssertTrue(s.ticked.isEmpty)
        try tick(.colour)
        try userClick(s.applyButton)
        await assertEventually("applied") { self.wc.window?.attachedSheet == nil }
        XCTAssertEqual(master(cues[1]), -10, "levels were not pasted")
    }

    /// An Audio cue copied onto a Fade and an Audio cue: Levels is offered, preset 4 ticks it, Apply gives
    /// both cues the copied levels, and one undo puts both back.
    func testAnAudioCuesLevelsPastedOntoAFadeAndAnAudioCueAreOneUndoStep() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[0]) { $0.master = -6 }
        try await setLevels(cues[1]) { $0.master = -10 }
        try await setLevels(fade) { $0.master = -20 }
        await sync()
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1], fade])
        try await chooseFromEditMenu()
        let s = try XCTUnwrap(sheet)
        XCTAssertNotNil(s.propertyChecks[.levels], "the Fade takes an Audio cue's levels")
        try pressPresetKey("4")
        XCTAssertEqual(s.ticked, [.levels])
        try pressInSheet("\r", code: 36)
        await assertEventually("both take the levels") {
            self.master(self.cues[1]) == -6 && self.master(self.fade) == -6
        }
        await wc.editor.undo()
        await assertEventually("one undo reverts both") {
            self.master(self.cues[1]) == -10 && self.master(self.fade) == -20
        }
    }

    /// #958 flow "Paste Levels": a Fade with input levels copied, Paste Cue Properties › Levels onto
    /// another Fade: its input levels come too.
    func testPasteLevels() async throws {
        try await pasteWorkspace()
        try await setLevels(fade) { $0.set(.input(1), db: -9) }
        let added = await wc.editor.add(.fade, after: [fade])
        let other = try XCTUnwrap(added)
        await sync()
        _ = await wc.editor.copySelection(of: [fade])
        await selectAll([other])
        try await chooseFromEditMenu()
        let s = try XCTUnwrap(sheet)
        try tick(.levels)
        try userClick(s.applyButton)
        await assertEventually("the other Fade takes the input levels") {
            self.store.model?.cue(other)?.raw["kind"]?["levels"]?["input_db"]?.arrayValue?.map(\.doubleValue)
                == [nil, -9]
        }
    }

    /// The previous set is what the last Apply sent, not that merged with older ticks of properties a
    /// different kind's sheet offered.
    func testPreviousSetIsNotMergedWithEarlierTicks() async throws {
        try await pasteWorkspace()
        _ = await wc.editor.copySelection(of: [fade])
        await selectAll([fade])
        try await chooseFromEditMenu()
        var s = try XCTUnwrap(sheet)
        try tick(.fadeCurve)
        try userClick(s.applyButton)
        await assertEventually("applied") { self.wc.window?.attachedSheet == nil }
        s = try await openSheetOnAudio()
        try tick(.colour)
        try userClick(s.applyButton)
        await assertEventually("applied") { self.wc.window?.attachedSheet == nil }
        _ = await wc.editor.copySelection(of: [fade])
        await selectAll([fade])
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        try pressPresetKey("p")
        XCTAssertEqual(s.ticked, [.colour], "only the last applied set")
        await closeSheet()
    }

    func testPreviousSetRemembersTheLastApply() async throws {
        try await pasteWorkspace()
        var s = try await openSheetOnAudio()
        try pressPresetKey("p")
        XCTAssertTrue(s.ticked.isEmpty, "first use: nothing applied yet, p ticks nothing")
        try tick(.colour)
        try tick(.levels)
        try userClick(s.applyButton)
        await assertEventually("applied") { self.wc.window?.attachedSheet == nil }
        _ = await wc.editor.copySelection(of: [cues[0]])
        await selectAll([cues[1]])
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        try pressPresetKey("p")
        XCTAssertEqual(s.ticked, [.colour, .levels], "exactly the last applied set")
        // A cancelled sheet is not a use.
        try pressPresetKey("c")
        try tick(.name)
        await closeSheet()
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        try pressPresetKey("p")
        XCTAssertEqual(s.ticked, [.colour, .levels])
        await closeSheet()
    }

    func testDefaultPopUpSetsTheStartingTicks() async throws {
        try await pasteWorkspace()
        var s = try await openSheetOnAudio()
        try chooseDefault(.audioLevels, in: s)
        XCTAssertTrue(s.ticked.isEmpty, "the sheet in front keeps its boxes")
        await closeSheet()
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        XCTAssertEqual(s.ticked, [.levels], "audio levels start ticked")
        XCTAssertEqual(s.defaultPopup.titleOfSelectedItem, loc("paste.preset.audioLevels"))
        try pressInSheet("\r", code: 36)
        await assertEventually("Return applied") { self.wc.window?.attachedSheet == nil }
        // Previous set: the last applied ticks.
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        try chooseDefault(.previous, in: s)
        await closeSheet()
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        XCTAssertEqual(s.ticked, [.levels], "the last applied ticks")
        try chooseDefault(.all, in: s)
        await closeSheet()
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        XCTAssertEqual(s.ticked, s.visible, "everything visible")
        await closeSheet()
    }

    func testTheDefaultSurvivesQuitAndRelaunchOnThisMac() async throws {
        try await pasteWorkspace()
        let suite = "paste-relaunch-\(UUID().uuidString)"
        wc.pasteDefaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        var s = try await openSheetOnAudio()
        try chooseDefault(.audioPatch, in: s)
        await closeSheet()
        // A relaunch reads the same per-Mac preferences again, whichever workspace is open: the choice is in
        // the stored domain itself, which a new process loads from disk, not only in this object.
        let stored = try XCTUnwrap(UserDefaults.standard.persistentDomain(forName: suite))
        XCTAssertEqual(stored[PastePreset.defaultKey] as? String, PastePreset.audioPatch.rawValue)
        wc.pasteDefaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        XCTAssertEqual(s.defaultPopup.titleOfSelectedItem, loc("paste.preset.audioPatch"))
        XCTAssertEqual(s.ticked, [.outputPatch])
        await closeSheet()
        // A damaged or unknown stored default falls back to clear; the sheet opens normally.
        wc.pasteDefaults.set("no such preset", forKey: PastePreset.defaultKey)
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        XCTAssertTrue(s.ticked.isEmpty)
        XCTAssertEqual(s.defaultPopup.titleOfSelectedItem, loc("paste.preset.clear"))
        await closeSheet()
        wc.pasteDefaults.set(42, forKey: PastePreset.defaultKey)
        try await chooseFromEditMenu()
        XCTAssertTrue(try XCTUnwrap(sheet).ticked.isEmpty)
        await closeSheet()
        wc.pasteDefaults.removePersistentDomain(forName: suite)
    }

    func testApplyAndUndoWithAPresetCancelPastesNothingAndLeavesTheDefault() async throws {
        try await pasteWorkspace()
        try await setLevels(cues[0]) { $0.master = -6 }
        await sync()
        var s = try await openSheetOnAudio()
        try pressPresetKey("4")
        try pressInSheet("\r", code: 36)
        await assertEventually("cue 2 takes the levels") { self.master(self.cues[1]) == -6 }
        await wc.editor.undo()
        await assertEventually("one undo reverts it") { self.master(self.cues[1]) == 0 }
        await wc.editor.redo()
        await assertEventually("redo reapplies") { self.master(self.cues[1]) == -6 }
        await wc.editor.undo()
        await assertEventually { self.master(self.cues[1]) == 0 }
        // Esc and Cancel paste nothing and keep the Default.
        let sent = wire.commands.count
        try await chooseFromEditMenu()
        s = try XCTUnwrap(sheet)
        try pressPresetKey("4")
        try userClick(s.cancelButton)
        await assertEventually("Cancel closed it") { self.wc.window?.attachedSheet == nil }
        await sync()
        XCTAssertEqual(wire.commands.count, sent)
        XCTAssertEqual(PastePreset.stored(wc.pasteDefaults), .clear, "the Default is as it was")
        XCTAssertEqual(master(cues[1]), 0)
    }
}
