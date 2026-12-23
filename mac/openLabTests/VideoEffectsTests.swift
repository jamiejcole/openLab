// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The Video FX tabs (VID-10) on the real engine: each flow of #1006 that the app has a part in, by what the
/// operator does in the inspector and what the tab, the list and the engine then hold. What the stage draws of
/// it is proven beside the stage host.
extension VideoCueTests {
    // The cues of `mac/TestShows/VideoEffects`.
    private static func fxCue(_ n: Int) -> ModelID {
        ModelID(String(format: "00000000-0000-0000-0000-0000000fc%03d", n))
    }
    private static let backdrop = fxCue(1)
    private static let ghost = fxCue(2)
    private static let fadeOfGhost = fxCue(3)
    private static let fadeOfBackdrop = fxCue(4)
    private static let title = fxCue(5)
    private static let oddFade = fxCue(6)
    private static let relativeFade = fxCue(7)

    private var fx: VideoFxPanel { wc.inspector.videoFx }
    private var fadeFx: VideoFxPanel { wc.inspector.fadeVideoFx }
    private var fxRows: [EffectRowView] { fx.list.rowViews }
    private var fxNames: [String] { fxRows.map(\.name.stringValue) }

    private func pictures(_ id: ModelID) -> [CueEffect] { CueEffect.list(of: store.model?.cue(id), .picture) }
    private func value(_ id: ModelID, _ n: Int, _ key: String) -> Double? {
        let list = pictures(id)
        return list.indices.contains(n) ? list[n].value(key)?.doubleValue : nil
    }

    private func showFx(_ id: ModelID) async throws {
        let fade = store.model?.cue(id)?.kindType == "fade"
        try await show(id, tab: fade ? "fadeVideoFx" : "videoFx")
        wc.window?.contentView?.layoutSubtreeIfNeeded()
    }

    private func addFx(_ kind: String) { choose(fx.add.popup, loc("effect.kind.\(kind)")) }

    private func mouse(_ type: NSEvent.EventType, _ view: NSView, _ at: NSPoint) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: view.convert(at, to: nil), modifierFlags: [], timestamp: 0,
                windowNumber: view.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
    }

    /// A press on a row that does not move.
    private func clickRow(_ row: EffectRowView) throws {
        let middle = NSPoint(x: row.bounds.midX, y: row.bounds.midY)
        row.mouseDown(with: try mouse(.leftMouseDown, row, middle))
        row.mouseUp(with: try mouse(.leftMouseUp, row, middle))
    }

    /// Whether `view` is whole inside `area`.
    private func isInside(_ view: NSView, _ area: NSView) -> Bool {
        area.bounds.insetBy(dx: -1, dy: -1).contains(view.convert(view.bounds, to: area))
    }

    // MARK: Flow 1

    /// Video cue with no effects → the colour effect chosen in the add menu → a ticked row, chosen, its controls
    /// at the right. In the least window the names shorten, the buttons stay whole and the controls scroll. Undo
    /// takes the row away.
    func testAddingTheColourEffectShowsATickedChosenRowWithItsControlsBesideItAndUndoRemovesIt() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.backdrop)
        XCTAssertEqual(tabs().last, "videoFx")
        XCTAssertFalse(fx.list.note.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(fx.list.note.stringValue, loc("effect.none"))
        XCTAssertEqual(
            fx.add.popup.itemTitles.dropFirst().map { $0 },
            ["colour", "exposure", "gamma", "tint", "invert", "temperature", "key", "shutter"].map {
                loc("effect.kind.\($0)")
            }, "the picture's effects, none of the sound's")

        addFx("colour")
        await soon("the engine holds it") { self.pictures(Self.backdrop).map(\.kind) == ["colour"] }
        XCTAssertEqual(fxNames, [loc("effect.kind.colour")])
        XCTAssertEqual(fxRows.first?.check.state, .on)
        XCTAssertTrue(fxRows.first?.edit.isHidden ?? false, "no window to open: its controls are here")
        XCTAssertEqual(fx.list.chosen, pictures(Self.backdrop).first?.id)
        XCTAssertEqual(fx.controls.title.stringValue, loc("effect.kind.colour"))
        XCTAssertEqual(Set(fx.controls.controls.keys), ["brightness", "contrast", "hue", "saturation"])
        XCTAssertEqual(fx.controls.controls["saturation"]?.field.stringValue, "1.00")
        XCTAssertGreaterThan(
            fx.controls.convert(.zero, to: nil).x, fx.list.convert(NSPoint(x: fx.list.bounds.maxX, y: 0), to: nil).x)

        // The least window: a long name is cut, the buttons and boxes are whole, more settings than fit scroll.
        let window = try XCTUnwrap(wc.window)
        window.setContentSize(NSSize(width: 800, height: 500))
        try await showFx(Self.ghost)
        let long = try XCTUnwrap(fxRows.last)
        long.layoutSubtreeIfNeeded()
        XCTAssertLessThan(long.name.frame.width, long.name.attributedStringValue.size().width, "the name is cut")
        for button in [long.check, long.remove] { XCTAssertTrue(isInside(button, long)) }
        for view in [fx.controls.reset, fx.blendPopup, fx.add.popup] as [NSView] {
            XCTAssertTrue(isInside(view, wc.inspector.view), "\(view.accessibilityIdentifier())")
        }
        let slider = try XCTUnwrap(fx.controls.controls["saturation"]?.slider)
        XCTAssertGreaterThanOrEqual(slider.frame.width, 36)
        let board = try XCTUnwrap(fx.controls.scroll.documentView)
        XCTAssertLessThanOrEqual(board.frame.width, fx.controls.scroll.contentSize.width + 1)

        try await showFx(Self.backdrop)
        _ = await store.undo()
        await soon("the row went") { self.fxRows.isEmpty && self.pictures(Self.backdrop).isEmpty }
        XCTAssertTrue(fx.controls.reset.isHidden, "and its controls")
    }

    // MARK: Flow 2

    /// Cue playing → saturation dragged to 0 → each step reaches the engine as the slider moves, the last one is
    /// where it was let go, and one undo puts the whole drag back.
    func testDraggingSaturationToZeroWhileTheCuePlaysIsLiveAndOneUndoStep() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.ghost)
        try await perform(.startSelected, on: Self.ghost)
        try await play(0.3)
        XCTAssertEqual(status(Self.ghost), loc("cue.state.running"))
        try await showFx(Self.ghost)
        let control = try XCTUnwrap(fx.controls.controls["saturation"])
        let middle = control.slider.bounds.midY
        let from = control.slider.knobX
        control.slider.mouseDown(with: try mouse(.leftMouseDown, control.slider, NSPoint(x: from, y: middle)))
        control.slider.mouseDragged(
            with: try mouse(.leftMouseDragged, control.slider, NSPoint(x: from - 1.5, y: middle)))
        await soon("a step of the drag, before the release") { (self.value(Self.ghost, 0, "saturation") ?? 1) < 0.5 }
        control.slider.mouseDragged(with: try mouse(.leftMouseDragged, control.slider, NSPoint(x: -20, y: middle)))
        XCTAssertEqual(control.field.stringValue, "0.00", "shown at once")
        control.slider.mouseUp(with: try mouse(.leftMouseUp, control.slider, NSPoint(x: -20, y: middle)))
        await soon("the last value") { self.value(Self.ghost, 0, "saturation") == 0 }
        XCTAssertEqual(status(Self.ghost), loc("cue.state.running"), "it plays on")
        _ = await store.undo()
        await soon("one undo takes the whole drag back") { self.value(Self.ghost, 0, "saturation") == 0.5 }
        XCTAssertEqual(control.field.stringValue, "0.50")

        // Typed: held within the range, and what is no number is refused with the old value put back.
        try typeInto(control.field, "9")
        await soon("held at the most") { self.value(Self.ghost, 0, "saturation") == 4 }
        try typeInto(control.field, "grey")
        XCTAssertEqual(control.field.stringValue, "4.00")
        XCTAssertEqual(
            wc.inspector.messageLabel.stringValue,
            String(format: loc("effect.value.invalid"), loc("effect.param.colour.saturation")))
    }

    // MARK: Flow 3

    /// Two effects → one unticked, then one dragged above the other → each is one step, the dragged one stays
    /// chosen, and order and ticks survive save and reopen.
    func testUntickingAnEffectAndDraggingItAboveAnotherSurvivesSaveAndReopen() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.ghost)
        let ids = pictures(Self.ghost).map(\.id)
        fxRows[0].check.performClick(nil)
        await soon("unticked") { self.pictures(Self.ghost).first?.isOn == false }
        let row = fxRows[1]
        let middle = NSPoint(x: row.bounds.midX, y: row.bounds.midY)
        row.mouseDown(with: try mouse(.leftMouseDown, row, middle))
        XCTAssertEqual(fx.list.chosen, ids[1], "a press chooses the row")
        let above = NSPoint(x: middle.x, y: middle.y + 45)
        row.mouseDragged(with: try mouse(.leftMouseDragged, row, above))
        row.mouseUp(with: try mouse(.leftMouseUp, row, above))
        await soon("the order") { self.pictures(Self.ghost).map(\.id) == [ids[1], ids[0]] + ids[2...] }
        XCTAssertEqual(fx.list.chosen, ids[1])
        XCTAssertEqual(fx.controls.title.stringValue, loc("effect.kind.tint"))

        let held = pictures(Self.ghost)
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        let copy = engine.folder.appendingPathComponent("reopened-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: folder, to: copy)
        let path = copy.appendingPathComponent("VideoEffects.openlab").path
        let again = Rig(engine: engine, workspace: try await engine.open(path: path))
        addTeardownBlock { @MainActor in again.client.stop() }
        let connected = await again.connect()
        XCTAssertTrue(connected)
        let cue = again.store.model?.cue(Self.ghost)
        XCTAssertEqual(CueEffect.list(of: cue, .picture), held)
        XCTAssertEqual(cue?.raw["kind"]?["blend_mode"], .string("screen"))
    }

    // MARK: Flow 4

    /// Two effects changed → the chosen one reset → only it returns to its defaults, in one undo step; removed →
    /// the one that takes its place is chosen, unchanged.
    func testResettingAnEffectLeavesTheOthersAndRemovingItChoosesTheNext() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.ghost)
        let before = pictures(Self.ghost)
        fire(fx.controls.reset)
        let defaults: [String: Double] = ["brightness": 0, "contrast": 1, "hue": 0, "saturation": 1]
        await soon("the defaults") {
            defaults.allSatisfy { key, value in self.value(Self.ghost, 0, key) == value }
        }
        XCTAssertEqual(Array(pictures(Self.ghost).dropFirst()), Array(before.dropFirst()), "the others as they were")
        _ = await store.undo()
        await soon("one undo") { self.pictures(Self.ghost) == before }

        fxRows[0].remove.performClick(nil)
        await soon("removed") { self.pictures(Self.ghost) == Array(before.dropFirst()) }
        XCTAssertEqual(fx.list.chosen, before[1].id)
        XCTAssertEqual(fx.controls.title.stringValue, loc("effect.kind.tint"))
        XCTAssertEqual(fx.controls.controls["amount"]?.field.stringValue, "0.80")
    }

    /// The tint: its colour is one swatch, off while it is sepia; a colour picked goes out as its three numbers in
    /// one undo step. An effect this openLab lacks can be chosen and has no controls.
    func testATintsColourIsOneSwatchAndAnUnknownEffectHasNoControls() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.ghost)
        try clickRow(fxRows[1])
        let well = try XCTUnwrap(fx.controls.well)
        XCTAssertNil(fx.controls.controls["red"], "no slider for a colour's parts")
        XCTAssertTrue(well.isEnabled)
        well.color = NSColor(srgbRed: 0, green: 0.2, blue: 1, alpha: 1)
        fire(well)
        await soon("the colour picked") {
            self.value(Self.ghost, 1, "red") == 0 && self.value(Self.ghost, 1, "green") == 0.2
                && self.value(Self.ghost, 1, "blue") == 1
        }
        _ = await store.undo()
        await soon("one undo") { self.value(Self.ghost, 1, "red") == 1 && self.value(Self.ghost, 1, "green") == 0.5 }
        choose(try XCTUnwrap(fx.controls.controls["mode"]?.popup), loc("effect.choice.tint.mode.0"))
        await soon("sepia") { self.value(Self.ghost, 1, "mode") == 0 }
        XCTAssertFalse(well.isEnabled, "sepia has its own colour")

        try clickRow(fxRows[3])
        XCTAssertTrue(fx.controls.scroll.isHidden)
        XCTAssertEqual(fx.controls.note.stringValue, loc("effect.noControls"))
    }

    /// The colour panel open on a tint's swatch → a Fade of that cue chosen, or another tab → the panel has let
    /// go of the swatch, and a colour still on its way changes neither the Fade nor the cue.
    func testTheColourPanelLeftOpenOnATintWritesNothingIntoAFadeChosenNext() async throws {
        try await openVideoShow("VideoEffects")
        addTeardownBlock { @MainActor in NSColorPanel.shared.close() }
        try await showFx(Self.ghost)
        try clickRow(fxRows[1])
        let well = try XCTUnwrap(fx.controls.well)
        well.activate(true)
        XCTAssertTrue(well.isActive)
        _ = try await show(Self.ghost, tab: "basics")
        XCTAssertFalse(well.isActive, "another tab")
        try await showFx(Self.ghost)
        well.activate(true)
        XCTAssertTrue(well.isActive)

        let (tint, fade) = (pictures(Self.ghost), pictures(Self.fadeOfGhost))
        try await showFx(Self.fadeOfGhost)
        XCTAssertFalse(well.isActive, "another cue")
        well.color = NSColor(srgbRed: 0, green: 0.2, blue: 1, alpha: 1)
        fire(well)
        // An edit after it, answered, shows that nothing was sent before.
        await send(.setProperty(Self.backdrop, .blendMode("multiply")), "a later edit")
        await soon("the later edit") { self.kind(Self.backdrop)?["blend_mode"] == .string("multiply") }
        XCTAssertEqual(pictures(Self.fadeOfGhost), fade, "the Fade")
        XCTAssertEqual(pictures(Self.ghost), tint, "the cue")
    }

    // MARK: Flow 5

    /// Two cues on one stage, both playing → the upper set to multiply in the blend menu → the engine holds it
    /// while both play on, and one undo puts it back. The menu holds every mode once.
    func testChoosingMultiplyForTheUpperOfTwoPlayingCuesIsLiveAndOneUndoStep() async throws {
        try await openVideoShow("VideoEffects")
        for id in [Self.backdrop, Self.ghost] { try await perform(.startSelected, on: id) }
        try await play(0.2)
        try await showFx(Self.ghost)
        XCTAssertEqual(fx.blendPopup.titleOfSelectedItem, BlendModes.title("screen"))
        let modes = fx.blendPopup.itemArray.compactMap { $0.representedObject as? String }
        XCTAssertEqual(modes.count, 24)
        XCTAssertEqual(Set(modes).count, 24)
        for mode in modes { XCTAssertFalse(BlendModes.title(mode).hasPrefix("blend."), mode) }
        choose(fx.blendPopup, BlendModes.title("multiply"))
        await soon("multiply") { self.kind(Self.ghost)?["blend_mode"] == .string("multiply") }
        for id in [Self.backdrop, Self.ghost] { XCTAssertEqual(status(id), loc("cue.state.running")) }
        _ = await store.undo()
        await soon("undone") { self.fx.blendPopup.titleOfSelectedItem == BlendModes.title("screen") }
        try await showFx(Self.backdrop)
        XCTAssertEqual(fx.blendPopup.titleOfSelectedItem, BlendModes.title("normal"), "a cue that says nothing")
        // Every mode is one the engine takes.
        for mode in modes.reversed() {
            await send(.setProperty(Self.backdrop, .blendMode(mode)), "the engine takes \(mode)")
        }
    }

    // MARK: Flow 9

    /// Fade aimed at a cue with the colour effect → the target's values taken, brightness alone ticked and
    /// changed → GO: the Fade runs and is not broken. A target without effects: the tab says there are none. The
    /// effect removed from the target: the Fade is broken and says why, and the tab shows the effect as gone.
    func testAFadeTakesItsTargetsPictureEffectsMovesTheTickedNumberAndSaysWhenOneIsGone() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.fadeOfGhost)
        let target = pictures(Self.ghost)
        XCTAssertEqual(fadeFx.list.rowViews.map(\.row.id), target.map(\.id), "the target's, in its order")
        for row in fadeFx.list.rowViews {
            XCTAssertTrue(row.check.isHidden && row.remove.isHidden && row.edit.isHidden, "only a name")
        }
        XCTAssertNotNil(brokenTip(Self.fadeOfGhost), "nothing to fade yet")

        fire(fadeFx.takeButton)
        await soon("the target's values, switched on, nothing ticked") {
            let held = self.pictures(Self.fadeOfGhost)
            return held.map(\.id) == target.prefix(3).map(\.id) && held.allSatisfy { $0.isOn && $0.ticks.isEmpty }
        }
        XCTAssertEqual(value(Self.fadeOfGhost, 0, "brightness"), 0.25)
        let brightness = try XCTUnwrap(fadeFx.controls.controls["brightness"])
        try XCTUnwrap(brightness.fades).performClick(nil)
        await soon("ticked") { self.pictures(Self.fadeOfGhost).first?.ticks == ["brightness"] }
        try typeInto(brightness.field, "-0.4")
        await soon("changed") { self.value(Self.fadeOfGhost, 0, "brightness") == -0.4 }
        await soon("something to fade") { self.brokenTip(Self.fadeOfGhost) == nil }
        XCTAssertEqual(pictures(Self.ghost), target, "the target's own are untouched")

        // Choices have no tick and are the target's, read only.
        try clickRow(fadeFx.list.rowViews[1])
        let mode = try XCTUnwrap(fadeFx.controls.controls["mode"])
        XCTAssertNil(mode.fades)
        XCTAssertFalse(mode.popup.isEnabled)
        XCTAssertEqual(mode.popup.titleOfSelectedItem, loc("effect.choice.tint.mode.1"))

        try await perform(.startSelected, on: Self.ghost)
        try await play(0.2)
        try await perform(.startSelected, on: Self.fadeOfGhost)
        try await play(1)
        XCTAssertEqual(status(Self.fadeOfGhost), loc("cue.state.running"))
        try await play(2.3)
        await soon("the Fade is done") { self.status(Self.fadeOfGhost) == nil }

        try await showFx(Self.fadeOfBackdrop)
        XCTAssertEqual(fadeFx.list.note.stringValue, loc("inspector.videoFx.none"))
        XCTAssertFalse(fadeFx.list.note.isHiddenOrHasHiddenAncestor)
        XCTAssertFalse(fadeFx.takeButton.isEnabled)

        try await showFx(Self.ghost)
        fxRows[0].remove.performClick(nil)
        await soon("broken, and why") {
            self.brokenTip(Self.fadeOfGhost)?.contains(loc("problem.effect_missing.picture")) == true
        }
        try await showFx(Self.fadeOfGhost)
        let gone = try XCTUnwrap(fadeFx.list.rowViews.last)
        XCTAssertTrue(gone.name.stringValue.contains(loc("fade.effects.gone")))
        gone.remove.performClick(nil)
        await soon("taken off the Fade") { !self.pictures(Self.fadeOfGhost).contains { $0.id == target[0].id } }
    }

    /// A Fade's first tick on an effect it holds nothing for yet adds an entry that moves that number alone, in
    /// one undo step.
    func testTickingANumberOfAFadeThatHoldsNothingYetAddsItsEntryInOneStep() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.fadeOfGhost)
        try XCTUnwrap(fadeFx.controls.controls["contrast"]?.fades).performClick(nil)
        await soon("its entry") { self.pictures(Self.fadeOfGhost).map(\.ticks) == [["contrast"]] }
        XCTAssertEqual(pictures(Self.fadeOfGhost).first?.isOn, true)
        XCTAssertEqual(value(Self.fadeOfGhost, 0, "contrast"), 1, "at the default")
        _ = await store.undo()
        await soon("undone") { self.pictures(Self.fadeOfGhost).isEmpty }
        XCTAssertEqual(fadeFx.controls.controls["contrast"]?.fades?.state, .off)
    }

    /// Entries from elsewhere: a ticked number out of an absolute Fade's range is flagged with what the Fade uses
    /// in its place; an entry that is off says that it moves nothing, and taking from the target switches it on.
    func testAFadeFlagsAValueOutOfRangeAndTakingFromTheTargetSwitchesAnEntryOn() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.oddFade)
        let rows = fadeFx.list.rowViews
        XCTAssertTrue(rows[0].name.stringValue.contains(loc("fade.videoFx.outOfRange")))
        let flag = try XCTUnwrap(fadeFx.controls.flags["contrast"])
        XCTAssertFalse(flag.isHidden)
        XCTAssertEqual(flag.stringValue, String(format: loc("fade.videoFx.uses"), "0.00"))
        XCTAssertEqual(fadeFx.controls.controls["contrast"]?.field.stringValue, "-0.50", "the number held is shown")
        XCTAssertEqual(fadeFx.controls.flags["brightness"]?.isHidden, true, "in range")
        XCTAssertTrue(rows[1].name.stringValue.contains(loc("fade.videoFx.off")))
        XCTAssertTrue(try XCTUnwrap(rows.last).name.stringValue.contains(loc("fade.effects.gone")))

        fire(fadeFx.takeButton)
        await soon("on, with its tick") {
            let held = self.pictures(Self.oddFade)
            return held.count == 3 && held[1].isOn && held[1].ticks == ["amount"]
        }
        XCTAssertEqual(value(Self.oddFade, 0, "contrast"), 1.5, "the target's")
        XCTAssertEqual(fadeFx.controls.flags["contrast"]?.isHidden, true)
        await soon("the lost one went, and the Fade is mended") { self.brokenTip(Self.oddFade) == nil }
    }

    /// A relative Fade holds signed amounts: a slider goes both ways about no change. The same number in an
    /// absolute one, chosen on the tab, is kept and flagged where the range does not hold it.
    func testARelativeFadeAddsSignedAmountsAndAModeChangeKeepsAndFlagsThem() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.relativeFade)
        let settings = wc.inspector.fadeSettings
        XCTAssertEqual(settings.videoFxModePopup.titleOfSelectedItem, loc("fade.mode.relative"))
        let brightness = try XCTUnwrap(fadeFx.controls.controls["brightness"])
        XCTAssertEqual(brightness.param.limits, -2...2)
        XCTAssertEqual(brightness.field.stringValue, "-0.25")
        let contrast = try XCTUnwrap(fadeFx.controls.controls["contrast"])
        XCTAssertEqual(contrast.slider.position, 0.5, accuracy: 0.001, "no change is in the middle")
        try XCTUnwrap(contrast.fades).performClick(nil)
        try typeInto(contrast.field, "-0.5")
        await soon("an amount below nothing") { self.value(Self.relativeFade, 0, "contrast") == -0.5 }
        XCTAssertEqual(fadeFx.controls.flags["contrast"]?.isHidden, true)
        await soon("a relative Fade of it is sound") { self.brokenTip(Self.relativeFade) == nil }

        choose(settings.videoFxModePopup, loc("fade.mode.absolute"))
        await soon("absolute") { self.kind(Self.relativeFade)?["mode"] == .string("absolute") }
        XCTAssertEqual(value(Self.relativeFade, 0, "contrast"), -0.5, "kept")
        XCTAssertEqual(
            fadeFx.controls.flags["contrast"]?.stringValue, String(format: loc("fade.videoFx.uses"), "0.00"))
        XCTAssertEqual(settings.modePopup.titleOfSelectedItem, loc("fade.mode.absolute"), "the Levels tab's too")
    }

    // MARK: Flow 10

    /// Text cue → the same tab in place of the note, with its blend mode and an effect added.
    func testATextCueHasTheSameVideoFXTab() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.title)
        XCTAssertEqual(tabs(), ["basics", "triggers", "io", "geometry", "text", "videoFx"])
        addFx("exposure")
        await soon("added") { self.pictures(Self.title).map(\.kind) == ["exposure"] }
        XCTAssertEqual(fx.controls.title.stringValue, loc("effect.kind.exposure"))
        choose(fx.blendPopup, BlendModes.title("overlay"))
        await soon("overlay") { self.kind(Self.title)?["blend_mode"] == .string("overlay") }
        XCTAssertEqual(pictures(Self.title).count, 1, "the effect is kept")
    }

    // MARK: Flow 13

    /// Several cues selected: the tab is absent. Show Mode, coming on in the middle of a drag, ends it: values are
    /// read, another row can be chosen, and nothing can be changed.
    func testSeveralCuesHaveNoVideoFXTabAndInShowModeItsValuesAreOnlyRead() async throws {
        try await openVideoShow("VideoEffects")
        wc.cueList.selectAsUser([Self.backdrop, Self.ghost])
        await soon("no such tab") { self.wc.inspector.isBatch && !self.tabs().contains("videoFx") }
        try await showFx(Self.ghost)
        let control = try XCTUnwrap(fx.controls.controls["contrast"])
        let middle = control.slider.bounds.midY
        let from = control.slider.knobX
        control.slider.mouseDown(with: try mouse(.leftMouseDown, control.slider, NSPoint(x: from, y: middle)))
        control.slider.mouseDragged(with: try mouse(.leftMouseDragged, control.slider, NSPoint(x: from + 6, y: middle)))
        await soon("live") { (self.value(Self.ghost, 0, "contrast") ?? 0) > 1.5 }
        await wc.requestShowMode(true)
        await soon("Show Mode") { self.wc.isShowMode && self.store.showMode }
        XCTAssertFalse(control.slider.isDragging, "the drag let go")
        let held = pictures(Self.ghost)
        control.slider.mouseDragged(with: try mouse(.leftMouseDragged, control.slider, NSPoint(x: 2, y: middle)))
        await sync()
        XCTAssertEqual(pictures(Self.ghost), held)
        for on in [
            control.slider.isEnabled, control.field.isEnabled, fx.blendPopup.isEnabled, fx.add.popup.isEnabled,
            fx.controls.reset.isEnabled, fxRows[0].check.isEnabled, fxRows[0].remove.isEnabled,
        ] { XCTAssertFalse(on) }
        try clickRow(fxRows[1])
        XCTAssertEqual(fx.controls.title.stringValue, loc("effect.kind.tint"), "another can be read")
        XCTAssertEqual(fx.controls.controls["amount"]?.field.stringValue, "0.80")
        XCTAssertEqual(fx.controls.well?.isEnabled, false)
        try await showFx(Self.oddFade)
        XCTAssertFalse(fadeFx.takeButton.isEnabled)
        XCTAssertEqual(fadeFx.controls.controls["contrast"]?.fades?.isEnabled, false)
    }

    // MARK: Flow 14

    /// A show with an effect this openLab does not have: a warning names it, its row says so, and an edit and a
    /// save beside it keep it whole.
    func testAnEffectThisOpenLabLacksIsNamedAndKeptThroughAnEditAndASave() async throws {
        try await openVideoShow("VideoEffects")
        let name = "A plug-in with a long name from another computer"
        await soon("a warning names it") {
            WarningRows.make(store: self.store).contains { ($0.title + $0.detail).contains(name) }
        }
        try await showFx(Self.ghost)
        let before = try XCTUnwrap(pictures(Self.ghost).last)
        XCTAssertTrue(try XCTUnwrap(fxRows.last).name.stringValue.hasPrefix(name))
        XCTAssertTrue(try XCTUnwrap(fxRows.last).name.stringValue.contains(loc("effect.missing")))
        fxRows[2].check.performClick(nil)
        await soon("an edit beside it") { self.pictures(Self.ghost)[2].isOn }
        XCTAssertEqual(pictures(Self.ghost).last, before)
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        let text = try String(contentsOf: folder.appendingPathComponent("VideoEffects.openlab"), encoding: .utf8)
        XCTAssertTrue(text.contains(name) && text.contains("a.b"))
    }

    /// What is typed for an effect and not entered goes to that effect when another row is chosen.
    func testAValueTypedAndNotEnteredGoesToItsOwnEffectWhenAnotherIsChosen() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.ghost)
        let field = try XCTUnwrap(fx.controls.controls["contrast"]?.field)
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText("2.5", replacementRange: editor.selectedRange())
        let tint = pictures(Self.ghost)[1]
        try clickRow(fxRows[1])
        await soon("the colour effect has it") { self.value(Self.ghost, 0, "contrast") == 2.5 }
        XCTAssertEqual(pictures(Self.ghost)[1], tint)
    }

    /// A temperature is typed with or without its K; the letter still means thousands after a small number.
    func testATypedTemperatureTakesItsUnit() {
        XCTAssertEqual(EffectText.typed("6500K", unit: "kelvin"), 6500)
        XCTAssertEqual(EffectText.typed("6500", unit: "kelvin"), 6500)
        XCTAssertEqual(EffectText.typed("6.5k", unit: "kelvin"), 6500)
        XCTAssertEqual(EffectText.typed("1.2k", unit: "hz"), 1200)
        XCTAssertEqual(EffectText.typed("-90\u{B0}", unit: "degrees"), -90)
        XCTAssertEqual(EffectText.typed("1.5 stops", unit: "stops"), 1.5)
    }

    /// Every picture effect, setting and choice in the engine's catalogue has words.
    func testEveryPictureEffectOfTheCatalogueHasWords() async throws {
        try await openVideoShow("VideoEffects")
        let catalogue = try XCTUnwrap(store.effects)
        let kinds = catalogue.kinds.filter { $0.medium == "picture" }
        XCTAssertEqual(catalogue.offered(.picture).map(\.kind), kinds.map(\.kind), "none is left out")
        for spec in kinds {
            var keys = ["effect.kind.\(spec.kind)"] + spec.params.map { "effect.param.\(spec.kind).\($0.key)" }
            for param in spec.params {
                if case .choice(let values, _, _) = param.range {
                    keys += values.map { "effect.choice.\(spec.kind).\(param.key).\(Int($0))" }
                }
            }
            for key in keys { XCTAssertNotEqual(loc(key), key) }
        }
    }
}
