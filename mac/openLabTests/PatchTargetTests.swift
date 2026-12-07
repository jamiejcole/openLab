// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// Fade and Reset cues aimed at an output patch (CT-10, CT-15, AUD-07; QLab 5 manual pp. 119-121,
/// 198-200, 681): each acceptance flow of the issue on the real engine, through the workspace window.
/// The `PatchTarget` test show: patches Main and Side; 1 a looping Audio cue on Main, 2 one on Side;
/// 3 a Fade and 4 a Reset aimed at cue 1; 5 a Fade aimed at Main (main level to -12 dB over 3 s),
/// 6 a Reset aimed at Main; 7 a Fade aimed at a patch the show does not have; 8 a Reset aimed at
/// Side; 9 a Memo.
@MainActor
final class PatchTargetTests: XCTestCase {
    private static func id(_ n: Int) -> ModelID { ModelID(String(format: "00000688-0000-4000-8000-%012x", n)) }
    private static let onMain = id(1)
    private static let onSide = id(2)
    private static let fade = id(3)
    private static let reset = id(4)
    private static let patchFade = id(5)
    private static let patchReset = id(6)
    private static let gonePatchFade = id(7)
    private static let sideReset = id(8)
    private static let memo = id(9)
    private static let main = id(0x101)
    private static let side = id(0x102)

    private var engine: TestEngine!
    private var rig: Rig!
    private var wc: WorkspaceWindowController!
    private var folder: URL?
    private var inspector: InspectorViewController { wc.inspector }
    private var store: WorkspaceStore { rig.store }
    private var list: ModelID { wc.cueList.listID ?? "" }
    private var menus: [NSMenu] = []

    override func setUp() async throws {
        engine = try await TestEngine.shared()
        let doc = try await engine.open("PatchTarget", edit: { [unowned self] in self.folder = $0 })
        try await show(doc)
    }

    override func tearDown() async throws {
        wc?.window?.close()
        wc = nil
        rig = nil
    }

    private func show(_ doc: ModelID) async throws {
        wc?.window?.close()
        rig = Rig(engine: engine, workspace: doc)
        guard await rig.connect() else { throw TestEngineError.notConnected }
        wc = WorkspaceWindowController(store: rig.store)
        let store = rig.store
        wc.onGo = { [unowned self] in
            let list = self.list
            Task { _ = await store.go(list: list) }
        }
        wc.cueList.presentPatchMenu = { [unowned self] menu, _, _ in self.menus.append(menu) }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1200, height: 800), display: false)
        wc.window?.makeKeyAndOrderFront(nil)
        await assertEventually { self.wc.cueList.roots.isEmpty == false }
    }

    // MARK: What the operator does

    private func select(_ ids: ModelID...) async {
        wc.cueList.selectAsUser(ids)
        await assertEventually { Set(self.wc.cueList.selectedIDs()) == Set(ids) }
        if ids.count == 1 { await assertEventually { self.inspector.cue?.id == ids.first } }
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        inspector.view.layoutSubtreeIfNeeded()
    }

    /// Closes the show (the window, then the engine's document) and opens its file again.
    private func reopen() async throws {
        let path = try XCTUnwrap(folder).appendingPathComponent("PatchTarget.openlab").path
        let doc = rig.doc
        wc.window?.close()
        _ = await engine.app.send({ .close(id: $0, doc: doc, discardChanges: true) })
        try await show(try await engine.open(path: path))
    }

    /// Selects `id` (the playhead follows) and presses GO; time moves on once the engine has taken
    /// the GO (the playhead has left the cue), so what the cue does is reported.
    private func go(_ id: ModelID) async throws {
        await select(id)
        await assertEventually { self.store.engineHeads[self.list] == id }
        wc.masthead.goButton.performClick(nil)
        await assertEventually("GO taken") { self.store.engineHeads[self.list] != id }
        try await rig.advance(0.05)
    }

    /// Picks `index` in `popup` as a click on its menu does.
    private func choose(_ popup: NSPopUpButton, _ index: Int) throws {
        XCTAssertFalse(popup.isHiddenOrHasHiddenAncestor, "the pop-up is drawn")
        XCTAssertTrue(popup.isEnabled, "the pop-up is enabled")
        popup.selectItem(at: index)
        let action = try XCTUnwrap(popup.action)
        NSApp.sendAction(action, to: popup.target, from: popup)
    }

    /// A key pressed with the list focused, as the app's key handling takes a cue-editing key: the
    /// workspace's key map names its action, and the list performs it.
    private func press(_ chars: String, _ flags: NSEvent.ModifierFlags = []) throws {
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: 17))
        let chord = try XCTUnwrap(KeyChord(event: event))
        let keys = TransportKeys(settings: store.model?.settings)
        let action = try XCTUnwrap(keys.editKey(for: chord), "the key map binds the key")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        switch action {
        case .cell(let column): XCTAssertTrue(wc.cueList.beginEditFromKey(column))
        default: XCTAssertTrue(wc.cueList.performEditKey(action))
        }
    }

    private func undo() async throws {
        await wc.editor.undo()
        try await rig.advance()
    }

    // MARK: What the window shows

    private func kind(_ id: ModelID) -> JSONValue? { store.model?.cue(id)?.raw["kind"] }
    private func onPatch(_ id: ModelID) -> Bool { kind(id)?["target_type"]?.stringValue == "patch" }
    private func patch(of id: ModelID) -> ModelID? { kind(id)?["target_patch"]?.stringValue.map { ModelID($0) } }

    private func cell(_ column: String, _ id: ModelID) -> CueCell? {
        let o = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = o.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        return o.view(atColumn: col, row: o.row(forItem: node), makeIfNecessary: true) as? CueCell
    }

    private func targetCell(_ id: ModelID) -> String? { cell("target", id)?.label.stringValue }
    private func stateTip(_ id: ModelID) -> String? { cell("status", id)?.images[1].toolTip }
    /// The state mark drawn on the row: nil while none is (an idle cue).
    private func shownState(_ id: ModelID) -> String? {
        guard let mark = cell("status", id)?.images[1], !mark.isHidden else { return nil }
        return mark.accessibilityLabel()
    }
    private func problems(_ id: ModelID) -> [String] { (store.problems[id] ?? []).map(\.type) }
    private func titles(_ popup: NSPopUpButton) -> [String] { popup.itemArray.map(\.title) }
    private var tabs: [String] { inspector.tabView.tabViewItems.compactMap { $0.identifier as? String } }

    /// The main level of `patch` as it plays now: a Fade's moved level, else nil (the saved level).
    private func liveMain(_ patch: ModelID) -> Double? {
        store.livePatchLevels[patch]?.first { $0.level == .master }?.db
    }

    // MARK: Flows

    /// Fade cue selected, Basics tab → a Cue/Patch pop-up beside the target; the same on a Reset;
    /// no other cue type shows it.
    func testAFadeOrResetCueShowsACueOrPatchPopUpBesideItsTargetAndNoOtherCueDoes() async throws {
        await select(Self.fade)
        let popup = inspector.targetTypePopup
        XCTAssertFalse(popup.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(titles(popup), [loc("inspector.targetType.cue"), loc("inspector.targetType.patch")])
        XCTAssertEqual(popup.indexOfSelectedItem, 0, "a Fade with a cue target shows Cue")
        XCTAssertTrue(inspector.targetPatchPopup.isHiddenOrHasHiddenAncestor)
        XCTAssertFalse(inspector.targetField.isHiddenOrHasHiddenAncestor, "the cue number field beside it")
        // Beside the target field, before it.
        XCTAssertLessThan(popup.frame.maxX, inspector.targetField.frame.minX)
        await select(Self.reset)
        XCTAssertFalse(popup.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(popup.indexOfSelectedItem, 0)
        await select(Self.patchReset)
        XCTAssertEqual(popup.indexOfSelectedItem, 1, "a Reset aimed at a patch shows Patch")
        for other in [Self.onMain, Self.memo] {
            await select(other)
            XCTAssertTrue(popup.isHiddenOrHasHiddenAncestor, "\(other)")
            XCTAssertTrue(inspector.targetPatchPopup.isHiddenOrHasHiddenAncestor)
        }
    }

    /// Fade with a cue target → Patch → the patch pop-up lists the patches; the Target cell shows the
    /// patch, the Levels tab a patch matrix where a level clicked turns active, and the cue is not
    /// broken; Cue again brings back its cue target.
    func testChoosingPatchShowsThePatchesTheTargetCellAndMatrixAndCueAgainKeepsTheCueTarget() async throws {
        await select(Self.fade)
        XCTAssertFalse(cell("name", Self.fade)?.label.stringValue.isEmpty ?? true, "named after its cue target")
        try choose(inspector.targetTypePopup, 1)
        await assertEventually("aimed at a patch") { self.onPatch(Self.fade) }
        await assertEventually("not named after the cue target it keeps") {
            self.cell("name", Self.fade)?.label.stringValue == ""
        }
        XCTAssertEqual(patch(of: Self.fade), Self.main, "the first patch")
        await assertEventually { !self.inspector.targetPatchPopup.isHidden }
        XCTAssertEqual(titles(inspector.targetPatchPopup), ["Main", "Side"])
        XCTAssertEqual(inspector.targetPatchPopup.titleOfSelectedItem, "Main")
        XCTAssertTrue(inspector.targetField.isHiddenOrHasHiddenAncestor, "the patch in the number's place")
        inspector.view.layoutSubtreeIfNeeded()
        XCTAssertLessThan(inspector.targetTypePopup.frame.maxX, inspector.targetPatchPopup.frame.minX)
        await assertEventually { self.targetCell(Self.fade) == "Main" }
        XCTAssertEqual(tabs, ["basics", "triggers", "curve", "fadeLevels"], "a patch's levels, no picture")
        // The main level it faded its cue to now fades the patch's: it is not broken.
        XCTAssertEqual(kind(Self.fade)?["patch_levels"]?["master_db"]?.doubleValue, -10)
        await assertEventually("not broken") { self.problems(Self.fade).isEmpty }
        await assertEventually { self.shownState(Self.fade) != loc("cue.state.broken") }
        XCTAssertEqual(kind(Self.fade)?["levels"]?["master_db"]?.doubleValue, -10, "its cue levels are kept")

        // The Levels tab: a row per cue output of the patch, a box per device output, the main level
        // active at -10.
        inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        let levels = inspector.fadeLevels
        XCTAssertEqual(levels.matrix.inputs, 2, "Main's two cue outputs")
        XCTAssertGreaterThanOrEqual(levels.matrix.outputCount, 2)
        levels.select(.master)
        XCTAssertEqual(levels.activeCheck.state, .on)

        // The other patch.
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        try choose(inspector.targetPatchPopup, 1)
        await assertEventually { self.patch(of: Self.fade) == Self.side }
        await assertEventually { self.targetCell(Self.fade) == "Side" }

        // Cue again: the cue target it had.
        try choose(inspector.targetTypePopup, 0)
        await assertEventually { !self.onPatch(Self.fade) }
        XCTAssertEqual(kind(Self.fade)?["target"]?.stringValue, Self.onMain.raw)
        await assertEventually { self.targetCell(Self.fade) == "1" }
        await assertEventually { !self.inspector.targetField.isHidden && self.inspector.targetPatchPopup.isHidden }
        XCTAssertEqual(inspector.targetField.stringValue, "1")
    }

    /// A level of a patch Fade ticked to fade starts where the patch has it now (its live level after
    /// a Fade moved it, else its saved one), not silent: ticked and run unchanged, it changes nothing.
    func testALevelTickedOnAPatchFadeStartsWhereThePatchHasItNow() async throws {
        await select(Self.fade)
        try choose(inspector.targetTypePopup, 1)
        await assertEventually { self.onPatch(Self.fade) }
        inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        let levels = inspector.fadeLevels
        func tick(_ slot: LevelSet.Slot, _ on: Bool) {
            levels.select(slot)
            levels.activeCheck.state = on ? .on : .off
            levels.activeCheck.sendAction(levels.activeCheck.action, to: levels.activeCheck.target)
        }
        // Saved: Main's main level is 0 dB; cue output 1 reaches device output 1 at 0 dB, not 2.
        tick(.master, false)
        await assertEventually { self.kind(Self.fade)?["patch_levels"]?["master_db"]?.doubleValue == nil }
        tick(.master, true)
        await assertEventually { self.kind(Self.fade)?["patch_levels"]?["master_db"]?.doubleValue == 0 }
        tick(.cross(input: 0, output: 0), true)
        await assertEventually {
            (self.kind(Self.fade)?["patch_levels"]?["crosspoints"]?.arrayValue ?? []).count == 1
        }
        tick(.cross(input: 0, output: 1), true)
        await assertEventually {
            let points = self.kind(Self.fade)?["patch_levels"]?["crosspoints"]?.arrayValue ?? []
            return points.map { $0["db"]?.doubleValue } == [0, LevelText.silence]
        }
        // Moved by a Fade: from where it is now.
        try await go(Self.patchFade)
        try await rig.advance(3.5)
        await assertEventually { self.liveMain(Self.main).map { abs($0 + 12) < 0.01 } ?? false }
        await select(Self.fade)
        inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        tick(.master, false)
        await assertEventually { self.kind(Self.fade)?["patch_levels"]?["master_db"]?.doubleValue == nil }
        tick(.master, true)
        await assertEventually {
            self.kind(Self.fade)?["patch_levels"]?["master_db"]?.doubleValue.map { abs($0 + 12) < 0.05 } ?? false
        }
    }

    /// A cue aimed at a patch with a long name: the Target column widens to show it whole, as it shows
    /// a cue target's number.
    func testTheTargetColumnShowsAPatchsWholeName() async throws {
        let long = "Surround rear pair"
        _ = await store.send(
            command: .setPatchProperty(Self.main, ["type": .string("name"), "value": .string(long)]))
        try await rig.advance()
        await assertEventually { self.targetCell(Self.patchFade) == long }
        await assertEventually {
            self.wc.cueList.view.layoutSubtreeIfNeeded()
            guard let label = self.cell("target", Self.patchFade)?.label else { return false }
            return label.frame.width >= label.intrinsicContentSize.width - 0.5
        }
        let column = try XCTUnwrap(wc.cueList.outlineView.tableColumns.first { $0.identifier.rawValue == "target" })
        XCTAssertGreaterThan(column.width, 42)
    }

    /// Fade aimed at Main, an Audio cue playing on each patch → GO → Main moves to -12 dB over 3 s and
    /// its patch editor follows; Side is unchanged; the level stays after the Fade ends. Pause holds
    /// it and Stop leaves it where it got to, as for any Fade.
    func testGoOnAPatchFadeMovesThatPatchOverItsDurationAndThePatchEditorFollows() async throws {
        let editor = PatchEditorWindowController(model: WorkspaceSettingsModel(store: store), patch: Self.main)
        defer { editor.window?.close() }
        try await go(Self.onMain)
        try await go(Self.onSide)
        try await go(Self.patchFade)
        try await rig.advance(1.5)
        let halfway = try XCTUnwrap(liveMain(Self.main), "Main is moving")
        XCTAssertLessThan(halfway, -0.5)
        XCTAssertGreaterThan(halfway, -11.5)
        XCTAssertNil(store.livePatchLevels[Self.side], "Side is not moved")
        await assertEventually("the patch editor follows") {
            editor.mainField.stringValue == LevelText.format(halfway)
        }
        try await rig.advance(2)
        await assertEventually { self.liveMain(Self.main).map { abs($0 + 12) < 0.01 } ?? false }
        await assertEventually { editor.mainField.stringValue == "-12.0" }
        try await rig.advance(1)
        XCTAssertEqual(liveMain(Self.main) ?? 0, -12, accuracy: 0.01, "it stays until reset")
        XCTAssertEqual(store.cueStates[Self.onMain]?.state, .running, "the cue on it plays on")
        XCTAssertEqual(store.model?.patches.first?.raw["master_db"]?.doubleValue, 0, "the saved level is not changed")
        XCTAssertEqual(store.document?.dirty, false, "nothing to save")

        // Run again from the saved level: paused, it holds; stopped, it stays where it got to.
        _ = await store.transport(.reset(cue: Self.patchReset))
        _ = await store.transport(.start(cue: Self.patchReset))
        try await rig.advance(0.1)
        XCTAssertNil(liveMain(Self.main))
        _ = await store.transport(.start(cue: Self.patchFade))
        try await rig.advance(1)
        _ = await store.transport(.pause(cue: Self.patchFade))
        try await rig.advance(0.1)
        let paused = try XCTUnwrap(liveMain(Self.main))
        try await rig.advance(2)
        XCTAssertEqual(liveMain(Self.main) ?? 0, paused, accuracy: 0.01, "paused: held")
        _ = await store.transport(.resume(cue: Self.patchFade))
        try await rig.advance(0.5)
        _ = await store.transport(.hardStop(cue: Self.patchFade))
        try await rig.advance(0.1)
        let stopped = try XCTUnwrap(liveMain(Self.main))
        XCTAssertLessThan(stopped, paused)
        try await rig.advance(2)
        XCTAssertEqual(liveMain(Self.main) ?? 0, stopped, accuracy: 0.01, "stopped: where it got to")
    }

    /// After the Fade, a Reset aimed at Main → back to the saved level at once, the cue on it still
    /// playing; Reset All does the same; the workspace stays saved and reopens at the saved level.
    func testAResetAimedAtThePatchPutsItsSavedLevelBackAtOnceAndTheShowStaysUnchanged() async throws {
        let editor = PatchEditorWindowController(model: WorkspaceSettingsModel(store: store), patch: Self.main)
        defer { editor.window?.close() }
        try await go(Self.onMain)
        try await go(Self.patchFade)
        try await rig.advance(3.5)
        await assertEventually { self.liveMain(Self.main) != nil }
        try await go(Self.patchReset)
        await assertEventually("back to the saved level") { self.store.livePatchLevels.isEmpty }
        await assertEventually { editor.mainField.stringValue == "0.0" }
        XCTAssertEqual(store.cueStates[Self.onMain]?.state, .running, "not stopped")
        XCTAssertNotEqual(shownState(Self.patchReset), loc("cue.state.broken"))

        // Reset All (the sidebar's button) for every faded patch.
        _ = await store.transport(.start(cue: Self.patchFade))
        try await rig.advance(1)
        XCTAssertNotNil(liveMain(Self.main))
        _ = await store.transport(.resetAll)
        try await rig.advance(0.1)
        await assertEventually { self.store.livePatchLevels.isEmpty }
        XCTAssertEqual(store.document?.dirty, false, "a patch fade never changes the show")

        // Faded again, then the show closed and opened again: the saved level.
        _ = await store.transport(.start(cue: Self.patchFade))
        try await rig.advance(3.5)
        editor.window?.close()
        try await reopen()
        XCTAssertTrue(store.livePatchLevels.isEmpty)
        XCTAssertEqual(store.model?.patches.first?.raw["master_db"]?.doubleValue, 0)
    }

    /// Fade and Reset cues selected (one, several, then with an Audio cue) → Option-T → each steps
    /// between Cue and Patch, the Audio cue is left alone, and one Undo puts them all back. The key is
    /// in the key map as an action that can be changed.
    func testOptionTStepsEachSelectedFadeAndResetBetweenCueAndPatchAndOneUndoPutsThemBack() async throws {
        XCTAssertTrue(WorkspaceKey.editingActions.contains(.cycleTargetType), "listed on the key map page")
        XCTAssertEqual(WorkspaceKey.cycleTargetType.defaultChord, KeyChord("t", [.option]))
        await select(Self.fade)
        try press("t", .option)
        await assertEventually { self.onPatch(Self.fade) }
        XCTAssertEqual(patch(of: Self.fade), Self.main)
        try press("t", .option)
        await assertEventually { !self.onPatch(Self.fade) }

        await select(Self.fade, Self.reset, Self.onMain)
        let audio = kind(Self.onMain)
        try press("t", .option)
        await assertEventually { self.onPatch(Self.fade) && self.onPatch(Self.reset) }
        XCTAssertEqual(kind(Self.onMain), audio, "the Audio cue is left alone")
        try await undo()
        await assertEventually("one undo puts both back") { !self.onPatch(Self.fade) && !self.onPatch(Self.reset) }

        // Cues on a patch step back to their cues.
        await select(Self.patchFade, Self.patchReset)
        try press("t", .option)
        await assertEventually { !self.onPatch(Self.patchFade) && !self.onPatch(Self.patchReset) }
        XCTAssertEqual(kind(Self.patchFade)?["target"]?.stringValue, Self.onMain.raw)
    }

    /// With no patch in the workspace the step has nothing to aim at: the cue stays on its cue and
    /// the notice says why.
    func testOptionTWithNoPatchLeavesTheCueOnItsCueAndSaysWhy() throws {
        let rig = try Rig.offline()
        let model = try XCTUnwrap(rig.store.model)
        let fade = try Cue(
            json: TestSnapshots.cueJSON(
                id: "f", number: "1", name: "",
                kind: .object(["type": .string("fade"), "target": .string("a")])))
        let empty = WorkspaceModel(
            id: model.id, name: model.name, settings: model.settings, patches: [], networkPatches: [], cueLists: [])
        XCTAssertNil(PatchTarget.cycled(fade, model: empty))
        XCTAssertFalse(loc("cuelist.target.noPatch").isEmpty)
        if let first = model.patches.first {
            XCTAssertEqual(PatchTarget.cycled(fade, model: model)?["target_patch"], .string(first.id.raw))
        }
    }

    /// A Fade aimed at a patch → T (Edit Target) or a double-click on its Target cell → a menu of
    /// patches instead of a number field; choosing one sets it; Undo and Redo move between them.
    func testTOrADoubleClickOnAPatchCuesTargetCellOffersThePatchesAndUndoRedoMovesBetweenThem() async throws {
        await select(Self.patchFade)
        try press("t")
        await assertEventually { self.menus.count == 1 }
        XCTAssertNil(wc.cueList.editingCell, "no number field")
        let menu = try XCTUnwrap(menus.last)
        XCTAssertEqual(menu.items.map(\.title), ["Main", "Side"])
        XCTAssertEqual(menu.items.map(\.state), [.on, .off])
        let item = menu.items[1]
        NSApp.sendAction(try XCTUnwrap(item.action), to: item.target, from: item)
        await assertEventually { self.patch(of: Self.patchFade) == Self.side }
        await assertEventually { self.targetCell(Self.patchFade) == "Side" }
        try await undo()
        await assertEventually { self.patch(of: Self.patchFade) == Self.main }
        await wc.editor.redo()
        try await rig.advance()
        await assertEventually { self.patch(of: Self.patchFade) == Self.side }

        // A double-click on the cell opens it too.
        let o = wc.cueList.outlineView
        let node = try XCTUnwrap(wc.cueList.node(Self.patchFade))
        wc.cueList.doubleClick(
            row: o.row(forItem: node), column: o.column(withIdentifier: NSUserInterfaceItemIdentifier("target")))
        await assertEventually { self.menus.count == 2 }
        XCTAssertEqual(menus.last?.items.map(\.state), [.off, .on])
    }

    /// Save and reopen with Fades and Resets aimed at patches, one at a patch since removed and one
    /// whose patch was renamed → they reopen aimed at their patches, the renamed one by its new name;
    /// the one at the removed patch shows broken saying its patch is gone. No crash.
    func testAShowWithPatchTargetsReopensAimedAtThemAndOneAtAGonePatchIsBrokenWithANotice() async throws {
        _ = await store.send(
            command: .setPatchProperty(Self.side, ["type": .string("name"), "value": .string("Side B")]))
        try await rig.advance()
        await assertEventually { self.targetCell(Self.sideReset) == "Side B" }
        if case .failure(let e) = await store.save() { XCTFail("save: \(e)") }
        try await reopen()
        XCTAssertEqual(patch(of: Self.patchFade), Self.main)
        XCTAssertEqual(patch(of: Self.patchReset), Self.main)
        XCTAssertEqual(patch(of: Self.sideReset), Self.side)
        await assertEventually { self.targetCell(Self.patchFade) == "Main" }
        XCTAssertEqual(targetCell(Self.sideReset), "Side B")
        XCTAssertTrue(problems(Self.patchFade).isEmpty)
        XCTAssertTrue(problems(Self.sideReset).isEmpty)
        // The gone patch: broken, saying so, on the Warnings page too.
        await assertEventually { self.shownState(Self.gonePatchFade) == loc("cue.state.broken") }
        XCTAssertEqual(problems(Self.gonePatchFade), ["patch_missing"])
        XCTAssertEqual(targetCell(Self.gonePatchFade), loc("cue.target.missing"))
        let tip = try XCTUnwrap(stateTip(Self.gonePatchFade))
        XCTAssertTrue(tip.contains(loc("problem.patch_missing.target")), tip)
        await select(Self.gonePatchFade)
        XCTAssertEqual(inspector.targetPatchPopup.titleOfSelectedItem, loc("inspector.io.patchGone"))
        XCTAssertEqual(inspector.targetNote.stringValue, loc("inspector.target.patchMissing"))
        let rows = WarningRows.make(store: store)
        XCTAssertTrue(rows.contains { $0.cue == Self.gonePatchFade }, "listed on the Warnings page")
    }

    /// A narrow inspector and Show Mode → the two pop-ups stay on the Target line without overlap; in
    /// Show Mode the Target cell still names the patch, Option-T and target edits do nothing, and a
    /// Fade aimed at a patch still runs from GO.
    func testInShowModeAndANarrowWindowThePatchTargetStaysDrawnAndOnlyGoActs() async throws {
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: .zero, size: window.minSize), display: true)
        await select(Self.patchFade)
        inspector.view.layoutSubtreeIfNeeded()
        let type = inspector.targetTypePopup
        let patch = inspector.targetPatchPopup
        let row = try XCTUnwrap(type.superview)
        XCTAssertTrue(row.bounds.contains(type.frame), "\(type.frame) in \(row.bounds)")
        XCTAssertTrue(row.bounds.contains(patch.frame), "\(patch.frame) in \(row.bounds)")
        XCTAssertFalse(type.frame.intersects(patch.frame))
        XCTAssertGreaterThan(patch.frame.width, 40, "the patch's name has room")

        wc.setShowMode(true)
        await assertEventually { self.inspector.isLocked }
        await select(Self.patchFade)
        XCTAssertFalse(type.isEnabled)
        XCTAssertFalse(patch.isEnabled)
        XCTAssertEqual(targetCell(Self.patchFade), "Main")
        let before = kind(Self.patchFade)
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        XCTAssertTrue(wc.cueList.performEditKey(.cycleTargetType), "the key is taken")
        XCTAssertFalse(wc.cueList.beginCellEdit(Self.patchFade, column: "target"))
        try await rig.advance()
        XCTAssertEqual(kind(Self.patchFade), before, "nothing changed")
        XCTAssertTrue(menus.isEmpty, "no patch menu")
        try await go(Self.onMain)
        try await go(Self.patchFade)
        try await rig.advance(3.5)
        await assertEventually { self.liveMain(Self.main).map { abs($0 + 12) < 0.01 } ?? false }
    }
}
