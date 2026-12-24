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
    private var fadeFx: FadeVideoFxPanel { wc.inspector.fadeVideoFx }
    /// The settings of the effect `n` of the Fade shown.
    private func fadeSettings(_ n: Int) throws -> EffectSettingsView {
        try XCTUnwrap(fadeFx.list.sections.indices.contains(n) ? fadeFx.list.sections[n] : nil).settings
    }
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
            [
                "colour", "exposure", "gamma", "tint", "invert", "temperature", "key", "shutter", "blur", "sharpen",
                "bloom", "shadow",
            ].map { loc("effect.kind.\($0)") }, "the picture's effects, none of the sound's")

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
        let brightness = try XCTUnwrap(fx.controls.controls["brightness"])
        XCTAssertGreaterThan(brightness.slider.frame.minX, brightness.field.frame.maxX, "the box before the slider")
        XCTAssertLessThan(
            fx.list.convert(NSPoint(x: 0, y: fx.list.bounds.maxY), to: nil).y,
            fx.add.popup.convert(.zero, to: nil).y, "the list is under the menu")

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
        // The colour panel dragged: a step on the way, then the colour it ends on.
        well.color = NSColor(srgbRed: 0.5, green: 0.4, blue: 0.5, alpha: 1)
        fire(well)
        await soon("a step on the way") { self.value(Self.ghost, 1, "red") == 0.5 }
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
        XCTAssertTrue(fx.controls.scroll.isHiddenOrHasHiddenAncestor)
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
        // All of them at once, one under the other.
        let sections = fadeFx.list.sections
        XCTAssertEqual(sections.map(\.title.stringValue), target.map(\.title), "the target's, in its order")
        XCTAssertTrue(sections.allSatisfy(\.remove.isHidden))
        let tops = sections.map(\.frame.minY)
        XCTAssertTrue(tops == tops.sorted() || tops == tops.sorted(by: >), "\(tops)")
        XCTAssertEqual(Set(tops).count, target.count)
        XCTAssertFalse(fadeFx.rate.view.isHiddenOrHasHiddenAncestor, "a Video cue's rate")
        // It names the tabs it has: the clip is silent, so there is no Levels tab.
        XCTAssertFalse(tabs().contains("fadeLevels"))
        let ticks = InspectorTabs.ticking(
            try XCTUnwrap(store.model?.cue(Self.fadeOfGhost)), model: try XCTUnwrap(store.model),
            media: store.mediaDurations)
        XCTAssertEqual(ticks, ["geometry", "audioFx", "videoFx"].map { loc("inspector.tab.\($0)") })
        for tab in ticks { XCTAssertTrue(brokenTip(Self.fadeOfGhost)?.contains(tab) == true, tab) }
        XCTAssertFalse(brokenTip(Self.fadeOfGhost)?.contains(loc("inspector.tab.levels")) == true)

        fire(fadeFx.takeButton)
        await soon("the target's values, switched on, nothing ticked") {
            let held = self.pictures(Self.fadeOfGhost)
            return held.map(\.id) == target.prefix(3).map(\.id) && held.allSatisfy { $0.isOn && $0.ticks.isEmpty }
        }
        XCTAssertEqual(value(Self.fadeOfGhost, 0, "brightness"), 0.25)
        let brightness = try XCTUnwrap(try fadeSettings(0).controls["brightness"])
        XCTAssertNotEqual(brightness.field.backgroundColor, FadeGeometryPanel.tickedFill)
        try XCTUnwrap(brightness.fades).performClick(nil)
        await soon("ticked") { self.pictures(Self.fadeOfGhost).first?.ticks == ["brightness"] }
        // The rate row on this tab edits the Fade's rate, as the one on its Audio FX tab does.
        fadeFx.rate.check.performClick(nil)
        await soon("the rate's box") { self.kind(Self.fadeOfGhost)?["rate"]?["on"] == .bool(true) }
        try typeInto(fadeFx.rate.field, "2")
        await soon("the rate to fade to") { self.kind(Self.fadeOfGhost)?["rate"]?["to"]?.doubleValue == 2 }
        XCTAssertEqual(fadeFx.rate.field.stringValue, "2")
        for _ in 0..<2 { _ = await store.undo() }
        await soon("two steps of undo") { self.kind(Self.fadeOfGhost)?["rate"]?["on"] != .bool(true) }
        XCTAssertEqual(fadeFx.rate.check.state, .off)
        try typeInto(brightness.field, "-0.4")
        await soon("changed") { self.value(Self.fadeOfGhost, 0, "brightness") == -0.4 }
        // What is drawn beside the number, not only the colour set: a box may paint its own over it.
        let box = brightness.field
        let drawn = try XCTUnwrap(box.bitmapImageRepForCachingDisplay(in: box.bounds))
        box.cacheDisplay(in: box.bounds, to: drawn)
        let fill = try XCTUnwrap(
            drawn.colorAt(x: drawn.pixelsWide / 8, y: drawn.pixelsHigh / 2)?.usingColorSpace(.sRGB))
        let wanted = FadeGeometryPanel.tickedFill
        XCTAssertEqual(fill.redComponent, wanted.redComponent, accuracy: 0.08, "its box stands out: \(fill)")
        XCTAssertEqual(fill.blueComponent, wanted.blueComponent, accuracy: 0.08, "its box stands out: \(fill)")
        // Its edge is seen in a light window and a dark one.
        for look in [NSAppearance.Name.aqua, .darkAqua] {
            let appearance = try XCTUnwrap(NSAppearance(named: look))
            wc.window?.appearance = appearance
            var edge: CGColor?
            appearance.performAsCurrentDrawingAppearance { edge = NSColor.separatorColor.cgColor }
            await soon("the edge in \(look.rawValue)") { box.layer?.borderColor == edge }
        }
        await soon("something to fade") { self.brokenTip(Self.fadeOfGhost) == nil }
        XCTAssertEqual(pictures(Self.ghost), target, "the target's own are untouched")

        // Choices have no tick and are the target's, read only.
        let mode = try XCTUnwrap(try fadeSettings(1).controls["mode"])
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
        XCTAssertEqual(fadeFx.list.board.note.stringValue, loc("inspector.videoFx.none"))
        XCTAssertFalse(fadeFx.list.board.note.isHiddenOrHasHiddenAncestor)
        XCTAssertFalse(fadeFx.takeButton.isEnabled)

        try await showFx(Self.ghost)
        fxRows[0].remove.performClick(nil)
        await soon("broken, and why") {
            self.brokenTip(Self.fadeOfGhost)?.contains(loc("problem.effect_missing.picture")) == true
        }
        try await showFx(Self.fadeOfGhost)
        let gone = try XCTUnwrap(fadeFx.list.sections.last)
        XCTAssertEqual(gone.trouble.stringValue, loc("fade.effects.gone"))
        gone.remove.performClick(nil)
        await soon("taken off the Fade") { !self.pictures(Self.fadeOfGhost).contains { $0.id == target[0].id } }
    }

    /// A Fade's first tick on an effect it holds nothing for yet adds an entry that moves that number alone, in
    /// one undo step.
    func testTickingANumberOfAFadeThatHoldsNothingYetAddsItsEntryInOneStep() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.fadeOfGhost)
        try XCTUnwrap(try fadeSettings(0).controls["contrast"]?.fades).performClick(nil)
        await soon("its entry") { self.pictures(Self.fadeOfGhost).map(\.ticks) == [["contrast"]] }
        XCTAssertEqual(pictures(Self.fadeOfGhost).first?.isOn, true)
        XCTAssertEqual(value(Self.fadeOfGhost, 0, "contrast"), 1, "at the default")
        _ = await store.undo()
        await soon("undone") { self.pictures(Self.fadeOfGhost).isEmpty }
        XCTAssertEqual(try fadeSettings(0).controls["contrast"]?.fades?.state, .off)
    }

    /// Entries from elsewhere: a ticked number out of an absolute Fade's range is flagged with what the Fade uses
    /// in its place; an entry that is off says that it moves nothing, and taking from the target switches it on.
    func testAFadeFlagsAValueOutOfRangeAndTakingFromTheTargetSwitchesAnEntryOn() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.oddFade)
        let sections = fadeFx.list.sections
        let colour = try fadeSettings(0)
        let flag = try XCTUnwrap(colour.flags["contrast"])
        XCTAssertFalse(flag.isHidden)
        XCTAssertEqual(flag.stringValue, String(format: loc("fade.videoFx.uses"), "0.00"))
        XCTAssertEqual(colour.controls["contrast"]?.field.stringValue, "-0.50", "the number held is shown")
        XCTAssertEqual(colour.flags["brightness"]?.isHidden, true, "in range")
        XCTAssertEqual(sections[1].trouble.stringValue, loc("fade.videoFx.off"))
        XCTAssertEqual(sections.last?.trouble.stringValue, loc("fade.effects.gone"))

        fire(fadeFx.takeButton)
        await soon("on, with its tick") {
            let held = self.pictures(Self.oddFade)
            return held.count == 3 && held[1].isOn && held[1].ticks == ["amount"]
        }
        XCTAssertEqual(value(Self.oddFade, 0, "contrast"), 1.5, "the target's")
        XCTAssertEqual(try fadeSettings(0).flags["contrast"]?.isHidden, true)
        await soon("the lost one went, and the Fade is mended") { self.brokenTip(Self.oddFade) == nil }
    }

    /// Fade that holds an effect its target has lost → a number typed for another effect, not entered, and the lost
    /// one's remove button clicked → the number is the Fade's and the lost one has gone. The target's effects are
    /// reordered and taken off meanwhile → what is typed for another stays, and a drag of another goes on.
    func testAFadesTypingAndDragSurviveAChangeOfTheListOfEffects() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.oddFade)
        func type(_ text: String, in field: NSTextField) throws {
            XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
            let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
        }
        // The effects of the Fade's target changed as by another client.
        func change(_ edit: EffectEdit, _ why: String) async {
            let command = Command(
                .object([
                    "type": .string("set_cue_property"), "id": .string(Self.ghost.raw),
                    "property": edit.property(in: .picture),
                ]))
            await send(command, why)
        }
        let lost = try XCTUnwrap(fadeFx.list.sections.last)
        XCTAssertFalse(lost.remove.isHidden)
        let colour = fadeFx.list.sections[0]
        let contrast = try XCTUnwrap(colour.settings.controls["contrast"])
        try type("0.7", in: contrast.field)
        lost.remove.performClick(nil)
        await soon("the number typed, and the lost one gone") {
            self.value(Self.oddFade, 0, "contrast") == 0.7 && self.pictures(Self.oddFade).count == 2
                && self.fadeFx.list.sections.count == 4
        }
        XCTAssertNil(lost.superview)
        XCTAssertEqual(contrast.field.stringValue, "0.70")

        try type("0.9", in: contrast.field)
        let ids = pictures(Self.ghost).map(\.id)
        await change(.move(ids[0], to: 1), "reordered")
        await soon("the colour effect is second") {
            self.fadeFx.list.sections.count == 4 && self.fadeFx.list.sections[1] === colour
        }
        XCTAssertTrue(fadeFx.list.board.column.arrangedSubviews[1] === colour, "drawn there too")
        XCTAssertEqual(colour.accessibilityIdentifier(), "effect-section-2")
        await change(.remove(ids[2]), "one taken off")
        await soon("three are left") { self.fadeFx.list.sections.count == 3 }
        XCTAssertEqual(contrast.field.currentEditor()?.string, "0.9", "still being typed")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await soon("entered") { self.value(Self.oddFade, 0, "contrast") == 0.9 }

        let slider = try XCTUnwrap(colour.settings.controls["saturation"]?.slider)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let (from, middle) = (slider.knobX, slider.bounds.midY)
        slider.mouseDown(with: try mouse(.leftMouseDown, slider, NSPoint(x: from, y: middle)))
        slider.mouseDragged(with: try mouse(.leftMouseDragged, slider, NSPoint(x: from + 6, y: middle)))
        await soon("a step of the drag") { (self.value(Self.oddFade, 0, "saturation") ?? 0) > 0 }
        await change(.move(ids[0], to: 0), "reordered back")
        await soon("the colour effect is first") { self.fadeFx.list.sections.first === colour }
        XCTAssertTrue(slider.isDragging, "the drag goes on")
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let end = NSPoint(x: slider.bounds.maxX + 20, y: slider.bounds.midY)
        slider.mouseDragged(with: try mouse(.leftMouseDragged, slider, end))
        slider.mouseUp(with: try mouse(.leftMouseUp, slider, end))
        await soon("where it was let go") { self.value(Self.oddFade, 0, "saturation") == 4 }
    }

    /// A relative Fade holds signed amounts: a slider goes both ways about no change. The same number in an
    /// absolute one, chosen on the Geometry tab, is kept and flagged where the range does not hold it.
    func testARelativeFadeAddsSignedAmountsAndAModeChangeKeepsAndFlagsThem() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.relativeFade)
        let colour = try fadeSettings(0)
        let brightness = try XCTUnwrap(colour.controls["brightness"])
        XCTAssertEqual(brightness.param.limits, -2...2)
        XCTAssertEqual(brightness.field.stringValue, "-0.25")
        let contrast = try XCTUnwrap(colour.controls["contrast"])
        XCTAssertEqual(contrast.slider.position, 0.5, accuracy: 0.001, "no change is in the middle")
        try XCTUnwrap(contrast.fades).performClick(nil)
        try typeInto(contrast.field, "-0.5")
        await soon("an amount below nothing") { self.value(Self.relativeFade, 0, "contrast") == -0.5 }
        XCTAssertEqual(colour.flags["contrast"]?.isHidden, true)
        await soon("a relative Fade of it is sound") { self.brokenTip(Self.relativeFade) == nil }

        _ = try await show(Self.relativeFade, tab: "fadeGeometry")
        choose(wc.inspector.fadeGeometry.modePopup, loc("fade.mode.absolute"))
        await soon("absolute") { self.kind(Self.relativeFade)?["mode"] == .string("absolute") }
        XCTAssertEqual(value(Self.relativeFade, 0, "contrast"), -0.5, "kept")
        try await showFx(Self.relativeFade)
        await soon("flagged") {
            (try? self.fadeSettings(0))?.flags["contrast"]?.stringValue
                == String(format: loc("fade.videoFx.uses"), "0.00")
        }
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
        XCTAssertEqual(try fadeSettings(0).controls["contrast"]?.fades?.isEnabled, false)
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
        XCTAssertEqual(fxRows.last?.trouble.stringValue, loc("effect.missing"))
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

    /// A number typed for an effect and not entered, on a Video cue and on a Fade, then Save → the show has it and
    /// the caret is still in the box, so that the next Space is not GO.
    func testSaveTakesANumberTypedForAnEffectAndLeavesTheCaretInItsBox() async throws {
        try await openVideoShow("VideoEffects")
        for (id, text) in [(Self.ghost, "2.5"), (Self.oddFade, "0.7")] {
            try await showFx(id)
            let settings = try (id == Self.ghost ? fx.controls.controls : fadeSettings(0).controls)
            let field = try XCTUnwrap(settings["contrast"]?.field)
            XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
            let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
            let saved = await app.saveWorkspace(store)
            XCTAssertTrue(saved)
            XCTAssertEqual(value(id, 0, "contrast"), Double(text), "in the show saved")
            XCTAssertNotNil(field.currentEditor(), "the caret stays in the box")
        }
    }

    /// Fades shown, then the cue with a long name again and again → its row is as wide as the list, the name cut
    /// with its whole in the tooltip, what is wrong readable, and the button whole: it takes the effect off.
    func testALongNamesRowKeepsItsButtonAfterFadesWereShown() async throws {
        try await openVideoShow("VideoEffects")
        for id in [Self.fadeOfGhost, Self.oddFade, Self.ghost, Self.fadeOfGhost, Self.ghost] { try await showFx(id) }
        let row = try XCTUnwrap(fxRows.last)
        row.layoutSubtreeIfNeeded()
        XCTAssertTrue(isInside(row, fx.list), "\(row.frame) in \(fx.list.bounds)")
        XCTAssertTrue(isInside(row.remove, row))
        XCTAssertLessThan(row.name.frame.maxX, row.remove.frame.minX)
        XCTAssertEqual(row.name.toolTip, row.row.title)
        XCTAssertGreaterThanOrEqual(row.trouble.frame.width, row.trouble.intrinsicContentSize.width)
        // A name with room beside it is drawn whole: its cell has nothing more to show.
        let short = try XCTUnwrap(fxRows.first?.name)
        XCTAssertEqual(short.stringValue, loc("effect.kind.colour"))
        XCTAssertNil(short.toolTip)
        XCTAssertEqual(short.cell?.expansionFrame(withFrame: short.bounds, in: short), .zero)
        XCTAssertNotEqual(row.name.cell?.expansionFrame(withFrame: row.name.bounds, in: row.name), .zero)
        row.remove.performClick(nil)
        await soon("taken off") { self.pictures(Self.ghost).count == 3 }
    }

    /// An effect added below what the list shows comes wholly into view.
    func testAnEffectAddedOutOfViewScrollsItsRowIntoView() async throws {
        try await openVideoShow("VideoEffects")
        try await showFx(Self.ghost)
        for kind in ["exposure", "gamma", "invert", "shutter"] {
            addFx(kind)
            await soon(kind) { self.pictures(Self.ghost).last?.kind == kind }
        }
        await soon("the last row whole") {
            self.wc.window?.contentView?.layoutSubtreeIfNeeded()
            guard let last = self.fxRows.last else { return false }
            return last.row.id == self.pictures(Self.ghost).last?.id && self.isInside(last, self.fx.list)
        }
        XCTAssertFalse(isInside(try XCTUnwrap(fxRows.first), fx.list), "the first went up")
    }

    /// Paste Cue Properties: a picture's effects and blend mode go from a Video cue to a Text cue, a Fade's effects
    /// to a Fade, and "every box" takes them along.
    func testVideoEffectsAndTheBlendModeArePastedFromOneCueToAnother() async throws {
        try await openVideoShow("VideoEffects")
        func paste(_ from: ModelID, _ to: ModelID) async throws -> [PasteProperty] {
            let (source, cue) = (try XCTUnwrap(store.model?.cue(from)), try XCTUnwrap(store.model?.cue(to)))
            let offered = PasteProperty.offered(
                from: source, to: [cue], media: store.mediaDurations, model: store.model)
            let last = try XCTUnwrap(offered.last)
            XCTAssertEqual(last.category, .videoEffects)
            let command = try XCTUnwrap(
                Command.transaction(
                    PasteProperty.commands(
                        Set(last.properties), from: source, to: [cue], media: store.mediaDurations,
                        model: store.model)))
            await send(command, "pasted")
            return last.properties
        }
        let picture = try await paste(Self.ghost, Self.title)
        XCTAssertEqual(picture, [.blendMode, .videoEffects])
        await soon("on the Text cue") { self.pictures(Self.title) == self.pictures(Self.ghost) }
        XCTAssertEqual(kind(Self.title)?["blend_mode"], .string("screen"))
        _ = await store.undo()
        await soon("one undo") { self.pictures(Self.title).isEmpty }
        let fade = try await paste(Self.oddFade, Self.fadeOfGhost)
        XCTAssertEqual(fade, [.videoEffects], "a Fade has no blend mode")
        await soon("on the Fade") { self.pictures(Self.fadeOfGhost) == self.pictures(Self.oddFade) }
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
