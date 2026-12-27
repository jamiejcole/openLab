// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The Text cue in the app (CT-05; QLab 5 manual pp. 222-224), each flow of #891 on the real engine with
/// a stage host on a virtual display: the operator's action on the window, then what the list, the
/// inspector and the stage show (colours read back from the stage host).
extension VideoCueTests {
    var textPanel: TextPanel { wc.inspector.textPanel }

    /// The workspace's first stage's size.
    func stageSize() throws -> (stage: ModelID, width: Double, height: Double) {
        let stage = try XCTUnwrap(store.model?.stages.first)
        return (stage.id, stage.raw["width"]?.doubleValue ?? 1920, stage.raw["height"]?.doubleValue ?? 1080)
    }

    func textKind(_ id: ModelID) -> JSONValue? { store.model?.cue(id)?.raw["kind"] }

    /// Adds a Text cue as the toolbar does and shows its Text tab.
    func addTextCue() async throws -> ModelID {
        let added = await wc.editor.add(.text)
        let id = try XCTUnwrap(added)
        await soon("the Text cue is selected") { self.wc.inspector.cue?.id == id }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "text")
        wc.window?.layoutIfNeeded()
        return id
    }

    /// Types `text` into the editing area as the keyboard does.
    func typeText(_ text: String) throws {
        let view = textPanel.textView
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(view))
        view.selectAll(nil)
        view.insertText(text, replacementRange: view.selectedRange())
    }

    func send(_ control: NSControl) { XCTAssertTrue(control.sendAction(control.action, to: control.target)) }

    func setColour(_ well: NSColorWell, _ r: Double, _ g: Double, _ b: Double) {
        well.color = NSColor(srgbRed: r, green: g, blue: b, alpha: 1)
        send(well)
    }

    /// The x fractions (of the stage) along the row `y` where the stage shows `colour`.
    func xs(of colour: String, row y: Double, from: Double = 0.2, to: Double = 0.8) async throws -> [Double] {
        let points = (0..<60).map { [from + (to - from) * Double($0) / 59, y] }
        let seen = named(await colours(try stageSize().stage, points))
        return zip(points, seen).filter { $0.1 == colour }.map { $0.0[0] }
    }

    /// The lines the editing area lays the text out in.
    func editorLines() -> Int {
        guard let layout = textPanel.textView.layoutManager, let container = textPanel.textView.textContainer else {
            return 0
        }
        layout.ensureLayout(for: container)
        var lines = 0
        layout.enumerateLineFragments(forGlyphRange: layout.glyphRange(for: container)) { _, _, _, _, _ in lines += 1 }
        return lines
    }

    func readoutSize() -> (Int, Int)? {
        let parts = textPanel.sizeLabel.stringValue.split(separator: "\u{d7}").compactMap { Int($0) }
        return parts.count == 2 ? (parts[0], parts[1]) : nil
    }

    // MARK: Flow: Add a Text cue

    /// The Text toolbar button (beside Video) or Cues > Text (Cmd-5) adds a Text cue after the selection: the
    /// text icon, named after its placeholder text, zero duration and waits, the six tabs with Video FX
    /// empty; with no stage assigned the row shows the broken mark and its reason.
    func testAddATextCue() async throws {
        try await openNewWorkspace()
        let firstStage = try XCTUnwrap(store.model?.stages.first?.id)
        let group = try XCTUnwrap(CueToolbarView.kinds.firstIndex { $0 == [.video, .text] }, "Text beside Video")
        let before = wc.cueList.roots.count
        wc.cueToolbar.add(group: group, segment: 1)
        await soon("a cue was added and selected") {
            self.wc.cueList.roots.count == before + 1 && self.wc.cueList.selectedIDs().count == 1
        }
        let id = try XCTUnwrap(wc.cueList.selectedIDs().first)
        await soon("the inspector shows it") { self.wc.inspector.cue?.id == id }
        XCTAssertEqual(store.model?.cue(id)?.kindType, "text")
        XCTAssertEqual(textKind(id)?["stage"]?.stringValue, firstStage.raw)
        let type = try XCTUnwrap(cueCell(id, "status")).images[4]
        XCTAssertEqual(Icon.drawing(shownBy: type.image), .kindText)
        XCTAssertEqual(type.accessibilityLabel(), loc("cue.type.text"))
        XCTAssertEqual(cell(id, "name"), "Text", "named after its default text")
        XCTAssertEqual(cell(id, "duration"), "00:00.00")
        XCTAssertEqual(store.model?.cue(id)?.raw["pre_wait"]?.doubleValue, 0)
        XCTAssertEqual(store.model?.cue(id)?.raw["post_wait"]?.doubleValue, 0)
        let tabs = wc.inspector.tabView.tabViewItems.compactMap { $0.identifier as? String }
        XCTAssertEqual(tabs, ["basics", "triggers", "io", "geometry", "text", "videoFx"])
        XCTAssertNil(brokenTip(id), "it has a stage")
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "videoFx")
        XCTAssertEqual(wc.inspector.videoFx.list.note.stringValue, loc("effect.none"), "present, with no effects yet")

        // Cues > Text (Cmd-5).
        let delegate = AppDelegate()
        delegate.appController = app
        let items = MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items)
        let entry = try XCTUnwrap(items.first { $0.keyEquivalent == "5" && $0.keyEquivalentModifierMask == [.command] })
        XCTAssertEqual(entry.representedObject as? String, "text")
        delegate.newCue(entry)
        await soon("the menu added a second cue") { self.wc.cueList.roots.count == before + 2 }
        XCTAssertEqual(store.model?.cue(try XCTUnwrap(wc.cueList.selectedIDs().first))?.kindType, "text")
        wc.setShowMode(true)
        XCTAssertFalse(delegate.validateMenuItem(entry), "no new cues in Show Mode")
    }

    /// With no stage assigned a new Text cue shows the broken mark and "no stage" as its reason, and
    /// assigning a good stage clears it.
    func testATextCueWithNoStageIsBrokenForThatAndAssigningOneClearsIt() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        await send(.setProperty(id, .stage(nil)), "no stage")
        await soon("no stage") { self.brokenTip(id)?.contains(loc("problem.no_stage")) == true }
        let stage = try XCTUnwrap(store.model?.stages.first?.id)
        await send(.setProperty(id, .stage(stage)), "a stage")
        await soon("fixed") { self.brokenTip(id) == nil }
    }

    // MARK: Flow: Find a Text cue by its words

    /// A Text cue with a name of its own is found by a word of its second line, which the list does not show.
    func testFindGoesToANamedTextCueByAWordOfItsSecondLine() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeText("Welcome\nThe HARBOUR bell")
        await soon("typed") { self.textKind(id)?["text"]?.stringValue == "Welcome\nThe HARBOUR bell" }
        await send(.setProperty(id, .name("Surtitle 1")), "a name")
        await soon("named") { self.cell(id, "name") == "Surtitle 1" }
        let added = await wc.editor.add(.memo)
        let other = try XCTUnwrap(added)
        await soon("another cue is selected") { self.wc.cueList.selectedIDs() == [other] }

        wc.openFind()
        let bar = wc.findBar
        bar.field.stringValue = "harbour"
        bar.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: bar.field))
        XCTAssertTrue(bar.nextButton.isEnabled, "found")
        bar.nextButton.performClick(nil)
        XCTAssertEqual(wc.cueList.selectedIDs(), [id])
        XCTAssertEqual(bar.countLabel.stringValue, "1 of 1")
        let row = wc.cueList.outlineView.selectedRow
        XCTAssertEqual((wc.cueList.outlineView.item(atRow: row) as? CueNode)?.id, id, "its row is selected")
    }

    func send(_ command: Command, _ what: String) async {
        guard case .success = await store.send(command: command) else { return XCTFail(what) }
    }

    // MARK: Flow: Edit the text, style and see it on the stage

    /// Two lines, a font and size, a text colour, a background colour and right alignment, then GO → the stage
    /// shows that text in those colours right-aligned inside the picture; the background is behind the picture
    /// only (the stage's black beside it) and the cue stays up until stopped; a Stop removes it.
    func testEditTheTextStyleAndSeeItOnTheStage() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let (stage, width, _) = try stageSize()
        try typeText("H")
        await soon("the text reached the engine") { self.textKind(id)?["text"]?.stringValue == "H" }
        textPanel.apply(font: try XCTUnwrap(NSFont(name: "Helvetica-Bold", size: 200)))
        setColour(textPanel.colourWell, 0, 1, 0)
        setColour(textPanel.backgroundWell, 0, 0, 1)
        textPanel.alignment.selectedSegment = 3
        send(textPanel.alignment)
        try typeInto(textPanel.widthField, "800")
        // Drawn at its own size in the middle of the stage.
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "geometry")
        choose(g.modePopup, 1)
        await soon("every edit is in the model") {
            let k = self.textKind(id)
            return k?["font"]?.stringValue == "Helvetica-Bold" && k?["font_size"]?.doubleValue == 200
                && k?["text_colour"]?.stringValue == "#00ff00" && k?["background"]?.stringValue == "#0000ff"
                && k?["align"]?.stringValue == "right" && k?["width"]?.doubleValue == 800
                && k?["fill_stage"] == .bool(false)
        }
        try await perform(.startSelected, on: id)
        try await play(0.5)
        let ends = await colours(stage, [[0.1, 0.5], [0.9, 0.5]])
        XCTAssertEqual(named(ends), ["black", "black"], "the stage's own black beside the picture")
        let inside = await colours(stage, [[0.5 - 400 / width + 0.01, 0.5 - 0.1]])
        XCTAssertEqual(named(inside), ["blue"], "the background colour fills the picture")
        let right = try await xs(of: "green", row: 0.5)
        XCTAssertFalse(right.isEmpty, "the letter is drawn")
        XCTAssertGreaterThan(right.min() ?? 0, 0.6, "right-aligned: the letter is in the right of the picture")
        try await play(4)
        XCTAssertEqual(status(id), loc("cue.state.running"), "it stays on stage until stopped")
        // A left alignment edited while it is up shows at its next start; Stop takes it away.
        try await perform(.stopSelected, on: id)
        try await play(0.3)
        let gone = await colours(stage, [[0.5, 0.5]])
        XCTAssertEqual(named(gone), ["black"])
        textPanel.alignment.selectedSegment = 0
        send(textPanel.alignment)
        await soon("left") { self.textKind(id)?["align"]?.stringValue == "left" }
        try await perform(.startSelected, on: id)
        try await play(0.5)
        let left = try await xs(of: "green", row: 0.5)
        XCTAssertLessThan(left.max() ?? 1, 0.4, "left-aligned: the letter is in the left of the picture")
    }

    /// With no background colour the stage's own black shows through.
    func testNoBackgroundColourLeavesTheStagesBlackThrough() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let (stage, _, _) = try stageSize()
        setColour(textPanel.colourWell, 0, 1, 0)
        send(textPanel.backgroundClear)
        await soon("no background") { self.textKind(id)?["background"] == .null }
        XCTAssertEqual(textPanel.backgroundClear.isEnabled, false, "nothing left to clear")
        try await perform(.startSelected, on: id)
        try await play(0.5)
        let row = named(await colours(stage, (0..<60).map { [0.3 + 0.4 * Double($0) / 59, 0.5] }))
        XCTAssertTrue(row.contains("green"), "the text")
        XCTAssertFalse(row.contains("blue"))
    }

    // MARK: Flow: Width, line spacing and the size readout

    /// Return in the Width and Line spacing boxes gives the keys back, so Space is GO again.
    func testReturnInTheTextBoxesGivesTheKeysBack() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeInto(textPanel.widthField, "600")
        XCTAssertFalse(wc.window?.firstResponder is NSText, "Width")
        await soon("600") { self.textKind(id)?["width"]?.doubleValue == 600 }
        try typeInto(textPanel.spacingField, "2")
        XCTAssertFalse(wc.window?.firstResponder is NSText, "Line spacing")
        await soon("2") { self.textKind(id)?["line_spacing"]?.doubleValue == 2 }
    }

    /// A width of 600 makes the picture 600 wide and the readout says so; clearing it returns to auto; line spacing
    /// moves the lines apart (the picture grows); a width of 0, a negative or a non-number is refused with the
    /// field restored; an absurd width marks the cue broken ("invalid size"), which clears when it is fixed.
    func testWidthLineSpacingAndTheSizeReadout() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeText("one two three four five six seven eight")
        await soon("typed") { self.textKind(id)?["text"]?.stringValue?.hasSuffix("eight") == true }
        let auto = try XCTUnwrap(readoutSize())
        XCTAssertEqual(textPanel.widthField.stringValue, "", "auto: an empty field with the word as its hint")
        XCTAssertEqual(textPanel.widthField.placeholderString, loc("inspector.text.auto"))
        try typeInto(textPanel.widthField, "600")
        await soon("600") { self.textKind(id)?["width"]?.doubleValue == 600 }
        let narrow = try XCTUnwrap(readoutSize())
        XCTAssertEqual(narrow.0, 600)
        XCTAssertGreaterThan(narrow.1, auto.1, "the lines wrap inside the width")
        // The editing area wraps at the Width too, not at its own width, and shows it centred.
        wc.window?.layoutIfNeeded()
        XCTAssertEqual(textPanel.textView.textContainer?.size.width, 600, "the editor wraps at the picture's width")
        XCTAssertGreaterThan(editorLines(), 1)
        // A fractional width reads as the stage host rounds it.
        try typeInto(textPanel.widthField, "600.4")
        await soon("600.4") { self.textKind(id)?["width"]?.doubleValue == 600.4 }
        XCTAssertEqual(try XCTUnwrap(readoutSize()).0, 600)
        try typeInto(textPanel.widthField, "600")
        await soon("600 back") { self.textKind(id)?["width"]?.doubleValue == 600 }
        try typeInto(textPanel.widthField, "")
        await soon("auto again") { self.textKind(id)?["width"] == .null }
        XCTAssertEqual(try XCTUnwrap(readoutSize()).0, auto.0)
        try typeInto(textPanel.widthField, "600")
        await soon("600 again") { self.textKind(id)?["width"]?.doubleValue == 600 }
        // Line spacing: the picture is taller.
        try typeInto(textPanel.spacingField, "2")
        await soon("spacing 2") { self.textKind(id)?["line_spacing"]?.doubleValue == 2 }
        XCTAssertGreaterThan(try XCTUnwrap(readoutSize()).1, narrow.1 * 3 / 2)
        // Refused with the field restored, never a crash.
        for bad in ["0", "-5", "wide"] {
            try typeInto(textPanel.widthField, bad)
            XCTAssertEqual(textPanel.widthField.stringValue, "600", "\(bad) restored")
            XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.text.widthRefused"), bad)
            XCTAssertEqual(textKind(id)?["width"]?.doubleValue, 600)
        }
        try typeInto(textPanel.widthField, "999999999")
        XCTAssertEqual(textPanel.widthField.stringValue, "600", "an absurd width is put back")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.text.widthTooWide"))
        XCTAssertEqual(textKind(id)?["width"]?.doubleValue, 600)
        try typeInto(textPanel.spacingField, "99")
        XCTAssertEqual(textPanel.spacingField.stringValue, "2")
        // An absurd width is accepted and breaks the cue with that reason; fixing it clears it.
        try typeInto(textPanel.widthField, "1000000")
        await soon("invalid size") { self.brokenTip(id)?.contains(loc("problem.invalid_size")) == true }
        wc.window?.layoutIfNeeded()
        let field = textPanel.widthField
        let needed = (field.stringValue as NSString).size(withAttributes: [.font: try XCTUnwrap(field.font)]).width
        XCTAssertLessThanOrEqual(needed + 8, field.frame.width, "a seven-digit width is not cut off")
        try typeInto(textPanel.widthField, "600")
        await soon("fixed") { self.brokenTip(id) == nil }
    }

    /// A line spacing under 1 never cuts a line: the picture the app draws holds as many rows of ink at 0.5 as at 1,
    /// and is taller; the stage host's own test says the same of its picture.
    func testALineSpacingUnderOneNeverCutsALine() throws {
        func inkRows(_ spacing: Double) throws -> (rows: Int, height: Int) {
            var spec = TextSpec()
            (spec.text, spec.width, spec.lineSpacing, spec.background) = ("H", 200, spacing, nil)
            let image = try XCTUnwrap(spec.image())
            let rep = try XCTUnwrap(NSBitmapImageRep(data: try XCTUnwrap(image.tiffRepresentation)))
            var rows = 0
            for y in 0..<rep.pixelsHigh
            where (0..<rep.pixelsWide).contains(where: { (rep.colorAt(x: $0, y: y)?.alphaComponent ?? 0) > 0.01 }) {
                rows += 1
            }
            return (rows, rep.pixelsHigh)
        }
        let full = try inkRows(1)
        let half = try inkRows(0.5)
        XCTAssertEqual(half.rows, full.rows, "the whole glyph is drawn at 0.5")
        XCTAssertGreaterThanOrEqual(half.height, full.rows)
    }

    /// The I/O tab is laid out the same whether it is opened directly or after the Triggers tab.
    func testTheTextIOTabLaysOutTheSameAfterTheTriggersTab() async throws {
        try await openNewWorkspace()
        _ = try await addTextCue()
        let popup = wc.inspector.videoIO.stagePopup
        func width(via first: String) -> CGFloat {
            wc.inspector.tabView.selectTabViewItem(withIdentifier: first)
            wc.window?.layoutIfNeeded()
            wc.inspector.tabView.selectTabViewItem(withIdentifier: "io")
            wc.window?.layoutIfNeeded()
            return popup.frame.width
        }
        let direct = width(via: "basics")
        XCTAssertGreaterThan(direct, 400, "the menu fills the row")
        XCTAssertEqual(width(via: "triggers"), direct, accuracy: 1)
    }

    /// The I/O tab opened for the first time in the least window: the stage menu takes the room up to Monitor, the
    /// size and Edit, which end at the tab's right edge.
    func testTheStageMenuFillsItsRowTheFirstTimeTheIOTabIsOpened() async throws {
        try await openNewWorkspace()
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        _ = try await addTextCue()
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "io")
        window.layoutIfNeeded()
        let tab = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
        let io = wc.inspector.videoIO
        for (what, row) in [("first", 0), ("after Text", 1)] {
            if row == 1 {
                wc.inspector.tabView.selectTabViewItem(withIdentifier: "text")
                window.layoutIfNeeded()
                wc.inspector.tabView.selectTabViewItem(withIdentifier: "io")
                window.layoutIfNeeded()
            }
            let edit = io.editStageButton.convert(io.editStageButton.bounds, to: tab)
            XCTAssertEqual(edit.maxX, tab.bounds.maxX - 12, accuracy: 4, "\(what): Edit at the right edge")
            XCTAssertGreaterThan(io.stagePopup.frame.width, 400, "\(what): the menu fills the row")
        }
    }

    /// The editing area stays black whatever the cue's background (that colour is behind the text only), keeps a
    /// vertical scroller, and a Text cue with no text has no name in the masthead either.
    func testTheEditingAreaStaysBlackAndAnEmptyTextCueHasNoName() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        setColour(textPanel.backgroundWell, 0, 0, 1)
        await soon("blue") { self.textKind(id)?["background"]?.stringValue == "#0000ff" }
        XCTAssertEqual(textPanel.textView.backgroundColor, .black, "the editing area is black")
        XCTAssertNotNil(textPanel.textView.textStorage?.attribute(.backgroundColor, at: 0, effectiveRange: nil))
        XCTAssertFalse(textPanel.scroll.autohidesScrollers)
        XCTAssertTrue(textPanel.scroll.hasVerticalScroller)
        try typeText("")
        await soon("empty") { self.textKind(id)?["text"]?.stringValue == "" }
        let cue = try XCTUnwrap(store.model?.cue(id))
        XCTAssertEqual(store.model?.listName(cue), "", "the name the list and the masthead show")
    }

    // MARK: Flow: The editor's preview zoom is only a view

    /// Tiny or huge text: 200 percent and 50 percent scale the editing area; the model, the size readout and what the
    /// stage would show do not change, and nothing about the zoom is saved in the cue.
    func testTheEditorsPreviewZoomIsOnlyAView() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let before = textKind(id)
        let readout = textPanel.sizeLabel.stringValue
        let size = try XCTUnwrap(textPanel.textView.font?.pointSize)
        for (percent, scale) in [(200, 2.0), (50, 0.5)] {
            let index = try XCTUnwrap(TextPanel.zooms.firstIndex(of: percent))
            textPanel.zoomPopup.selectItem(at: index)
            send(textPanel.zoomPopup)
            XCTAssertEqual(try XCTUnwrap(textPanel.textView.font?.pointSize), size * scale, accuracy: 0.01)
            XCTAssertEqual(textPanel.sizeLabel.stringValue, readout, "the picture's size does not change")
            try await play(0)
            XCTAssertEqual(textKind(id), before, "nothing was sent")
        }
        // Show Mode locks the style but not the zoom.
        wc.setShowMode(true)
        XCTAssertFalse(textPanel.widthField.isEnabled)
        XCTAssertTrue(textPanel.zoomPopup.isEnabled)
        XCTAssertFalse(textPanel.textView.isEditable)
    }

    // MARK: Flow: Geometry works as for Video cues

    /// Fill-stage mode and custom mode; position, scale and layer and opacity by typing: the text moves, scales,
    /// stacks and fades on the stage as a Video cue's picture does.
    func testGeometryWorksForATextCueAsForAVideoCue() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let (stage, _, _) = try stageSize()
        // Text and background both blue: the picture is solid, so any point inside it reads blue.
        setColour(textPanel.backgroundWell, 0, 0, 1)
        setColour(textPanel.colourWell, 0, 0, 1)
        await soon("blue") {
            self.textKind(id)?["background"]?.stringValue == "#0000ff"
                && self.textKind(id)?["text_colour"]?.stringValue == "#0000ff"
        }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "geometry")
        wc.window?.layoutIfNeeded()
        XCTAssertEqual(g.modePopup.titleOfSelectedItem, loc("inspector.geometry.mode.fill"), "fill stage by default")
        XCTAssertNotNil(g.thumbnail.picture, "the preview is the text's own picture")
        XCTAssertNotNil(g.thumbnail.image, "drawn")
        choose(g.stylePopup, 2)
        await soon("stretch") { self.textKind(id)?["fill_style"]?.stringValue == "stretch" }
        try await perform(.startSelected, on: id)
        try await play(0.4)
        let covered = await colours(stage, [[0.02, 0.02], [0.98, 0.98]])
        XCTAssertEqual(named(covered), ["blue", "blue"], "stretched over the whole stage")
        choose(g.modePopup, 1)
        await soon("custom") { self.textKind(id)?["fill_stage"] == .bool(false) }
        try typeInto(g.xField, "-700")
        try typeInto(g.scaleXField, "0.5")
        await soon("moved and scaled") {
            self.textKind(id)?["translation"]?["x"]?.doubleValue == -700
                && self.textKind(id)?["scale"]?["x"]?.doubleValue == 0.5
        }
        // 700 px left of the centre of a 1920 px stage is x 260 (0.135).
        let moved = await colours(stage, [[0.5, 0.5], [260.0 / 1920, 0.5]])
        XCTAssertEqual(named(moved), ["black", "blue"], "moved left, away from the middle")
        try typeInto(g.opacityField, "50")
        await soon("half") { self.textKind(id)?["opacity"]?.doubleValue == 0.5 }
        let half = await colours(stage, [[260.0 / 1920, 0.5]])
        XCTAssertTrue((100...160).contains(Int(half[0][2])), "\(half)")
        try typeInto(g.layerField, "3")
        await soon("layer") { self.textKind(id)?["layer"]?.doubleValue == 3 }
        // A drag on the preview moves the picture on the stage (back to the middle), a turn is stored as the
        // orientation, and the stage shows both.
        g.dragged(to: CGPoint(x: 0, y: 0), ended: true)
        await soon("dragged") { self.textKind(id)?["translation"]?["x"]?.doubleValue == 0 }
        let middle = await colours(stage, [[0.5, 0.5], [260.0 / 1920, 0.5]])
        XCTAssertTrue((100...160).contains(Int(middle[0][2])), "the picture is in the middle now: \(middle)")
        XCTAssertEqual(named([middle[1]]), ["black"], "and gone from where it was")
        let quarter = (0.5).squareRoot() / 2
        g.turned(Orientation(w: 2 * quarter, x: 0, y: 0, z: 2 * quarter), ended: true)
        await soon("turned") {
            let o = self.textKind(id)?["orientation"]
            return abs((o?["z"]?.doubleValue ?? 0) - (0.5).squareRoot()) < 0.001
        }
    }

    // MARK: Flow: Fade cues drive a Text cue

    /// A Fade cue made with a Text cue selected takes it as its target, shows its Geometry tab and fades the text out
    /// as it does a Video cue's picture, "stop target when done" stopping it.
    func testFadeCuesDriveATextCue() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let (stage, _, _) = try stageSize()
        setColour(textPanel.backgroundWell, 0, 0, 1)
        setColour(textPanel.colourWell, 0, 0, 1)
        await soon("blue") {
            self.textKind(id)?["background"]?.stringValue == "#0000ff"
                && self.textKind(id)?["text_colour"]?.stringValue == "#0000ff"
        }
        let added = await wc.editor.add(.fade)
        let fade = try XCTUnwrap(added)
        await soon("the Fade targets the Text cue") {
            self.store.model?.cue(fade)?.raw["kind"]?["target"]?.stringValue == id.raw
        }
        XCTAssertFalse(brokenTip(fade)?.contains(loc("problem.target_wrong_kind")) ?? false, "a Text cue is a target")
        let tabs = wc.inspector.tabView.tabViewItems.compactMap { $0.identifier as? String }
        XCTAssertTrue(tabs.contains("fadeGeometry"), "its picture values: \(tabs)")
        XCTAssertFalse(tabs.contains("fadeLevels"), "a Text cue has no levels")
        // Opacity to 0 over 1 s, stopping the target when done.
        await send(
            .setProperty(
                fade,
                .kindFields([
                    "duration": .double(1), "stop_target_when_done": .bool(true),
                    "geometry": .object(["fade_opacity": .bool(true), "opacity": .double(0)]),
                ])), "the fade")
        try await perform(.startSelected, on: id)
        try await play(0.4)
        let full = await colours(stage, [[0.5, 0.5]])
        XCTAssertEqual(named(full), ["blue"])
        click(fade)
        XCTAssertNil(brokenTip(fade), "with its picture value ticked it has something to fade")
        try await perform(.startSelected, on: fade)
        try await play(0.5)
        let mid = await colours(stage, [[0.5, 0.5]])
        XCTAssertTrue((40...220).contains(Int(mid[0][2])), "half way down: \(mid)")
        try await play(1)
        let after = await colours(stage, [[0.5, 0.5]])
        XCTAssertEqual(named(after), ["black"])
        XCTAssertNotEqual(status(id), loc("cue.state.running"), "stopped when done")
    }

    // MARK: Flow: Broken states

    /// A Text cue in a font this Mac lacks is broken with that reason, the tab says the font is shown in another,
    /// GO draws nothing and the show goes on to the next cue, and choosing a font that is there clears it; saving before
    /// the font is installed makes the cue take the stand-in font, so it is not broken when reopened.
    func testBrokenStatesOfATextCue() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let (stage, _, _) = try stageSize()
        await send(.setProperty(id, .kindFields(["font": .string("No-Such-Font-For-Tests")])), "font")
        await soon("missing font") {
            self.brokenTip(id)?.contains("No-Such-Font-For-Tests") == true
        }
        XCTAssertTrue(brokenTip(id)?.contains("not installed") == true)
        XCTAssertEqual(
            textPanel.fontNote.stringValue, String(format: loc("inspector.text.fontMissing"), "No-Such-Font-For-Tests"))
        XCTAssertNotNil(textPanel.textView.font, "drawn in a stand-in font")
        XCTAssertNotEqual(textPanel.textView.font?.fontName, "No-Such-Font-For-Tests")
        // GO draws nothing.
        wc.masthead.goButton.performClick(nil)
        try await play(0.5)
        let none = await colours(stage, [[0.5, 0.5], [0.4, 0.5]])
        XCTAssertEqual(named(none), ["black", "black"])
        // Another font clears it.
        click(id)
        await soon("shown") { self.wc.inspector.cue?.id == id }
        textPanel.apply(font: try XCTUnwrap(NSFont(name: "Helvetica", size: 72)))
        await soon("fixed") { self.brokenTip(id) == nil }
        // Saved before the missing font is installed, the cue takes the stand-in font (QLab 5 manual p. 224): the
        // saved file holds it, and the cue is no longer broken after reopening.
        await send(.setProperty(id, .kindFields(["font": .string("No-Such-Font-For-Tests")])), "font again")
        await soon("broken again") { self.brokenTip(id)?.contains("No-Such-Font-For-Tests") == true }
        let path = engine.folder.appendingPathComponent("broken-font-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        await soon("the stand-in is the cue's font") { self.textKind(id)?["font"]?.stringValue == "Helvetica-Bold" }
        _ = await app.session.close(doc: doc, discardChanges: true)
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        await assertEventually("the window shows the workspace") {
            self.app.windows[self.doc]?.store.model != nil && self.app.windows[self.doc]?.cueList.listID != nil
        }
        XCTAssertEqual(textKind(id)?["font"]?.stringValue, "Helvetica-Bold", "the saved file holds the stand-in")
        await soon("not broken") { self.brokenTip(id) == nil }
    }

    // MARK: Flow: Save, reopen, undo

    /// Settings changed (text, font, size, colours, alignment, width, spacing, geometry), saved, closed and reopened
    /// match; each edit is one undo step, and undo and redo restore the text and its picture; Show Mode locks
    /// the controls; a duplicate and Paste Properties carry the settings.
    func testSaveReopenUndoOfATextCue() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeText("Saved\nText")
        await soon("text") { self.textKind(id)?["text"]?.stringValue == "Saved\nText" }
        textPanel.apply(font: try XCTUnwrap(NSFont(name: "Menlo-Regular", size: 90)))
        setColour(textPanel.colourWell, 1, 0.5, 0)
        setColour(textPanel.backgroundWell, 0, 0, 0.5)
        textPanel.alignment.selectedSegment = 3
        send(textPanel.alignment)
        try typeInto(textPanel.widthField, "700")
        try typeInto(textPanel.spacingField, "1.5")
        textPanel.colourWell.activate(true)
        XCTAssertTrue(textPanel.colourWell.isActive)
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "geometry")
        XCTAssertFalse(textPanel.colourWell.isActive, "the colour panel left open is not the hidden tab's")
        choose(g.modePopup, 1)
        try typeInto(g.opacityField, "80")
        await soon("every edit in the model") {
            let k = self.textKind(id)
            return k?["width"]?.doubleValue == 700 && k?["line_spacing"]?.doubleValue == 1.5
                && k?["opacity"]?.doubleValue == 0.8 && k?["fill_stage"] == .bool(false)
                && k?["align"]?.stringValue == "right"
        }
        let settled = textKind(id)
        // One undo step for the last edit (the opacity), and redo puts it back.
        _ = await store.undo()
        await soon("opacity undone") { self.textKind(id)?["opacity"]?.doubleValue == 1 }
        _ = await store.redo()
        await soon("opacity redone") { self.textKind(id)?["opacity"]?.doubleValue == 0.8 }
        _ = await store.undo()
        _ = await store.undo()
        _ = await store.undo()
        await soon("three steps back: the mode and the spacing") {
            self.textKind(id)?["fill_stage"] == .bool(true) && self.textKind(id)?["line_spacing"]?.doubleValue == 1
        }
        XCTAssertEqual(textKind(id)?["width"]?.doubleValue, 700, "the width before them is still set")
        for _ in 0..<3 { _ = await store.redo() }
        await soon("forward again") { self.textKind(id) == settled }
        // Save, close, reopen: every setting matches, and so does the picture's size.
        let readout = textPanel.sizeLabel.stringValue
        let path = engine.folder.appendingPathComponent("text-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        await assertEventually("the window shows the workspace") {
            self.app.windows[self.doc]?.store.model != nil && self.app.windows[self.doc]?.cueList.listID != nil
        }
        XCTAssertEqual(textKind(id), settled, "every setting is as it was")
        click(id)
        await soon("shown") { self.wc.inspector.cue?.id == id }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "text")
        XCTAssertEqual(textPanel.sizeLabel.stringValue, readout)
        XCTAssertEqual(textPanel.textView.string, "Saved\nText")
        // Undo and redo of a text edit bring back the text and the picture's size.
        try typeText("Short")
        await soon("short") { self.textKind(id)?["text"]?.stringValue == "Short" }
        XCTAssertNotEqual(textPanel.sizeLabel.stringValue, readout, "a different text, a different picture")
        _ = await store.undo()
        await soon("text undone") { self.textKind(id)?["text"]?.stringValue == "Saved\nText" }
        XCTAssertEqual(textPanel.sizeLabel.stringValue, readout, "the picture is the old one's")
        XCTAssertEqual(textPanel.textView.string, "Saved\nText")
        _ = await store.redo()
        await soon("text redone") { self.textKind(id)?["text"]?.stringValue == "Short" }
        XCTAssertEqual(textPanel.textView.string, "Short")
        // Show Mode: the controls lock.
        wc.setShowMode(true)
        XCTAssertFalse(textPanel.fontButton.isEnabled)
        XCTAssertFalse(textPanel.alignment.isEnabled)
        XCTAssertFalse(textPanel.textView.isEditable)
    }

    // MARK: Flow: Edit > Format and Paste and Match Style

    /// The Edit menu's items by what they do: the Format items by `TextFormat`, and Paste and Match Style.
    private func formatMenu() -> (delegate: AppDelegate, format: [TextFormat: NSMenuItem], pasteMatch: NSMenuItem) {
        let delegate = AppDelegate()
        delegate.appController = app
        let edit = MainMenu.make().edit
        func all(_ menu: NSMenu) -> [NSMenuItem] { menu.items.flatMap { [$0] + ($0.submenu.map(all) ?? []) } }
        let items = all(edit)
        var byFormat: [TextFormat: NSMenuItem] = [:]
        for item in items {
            if let raw = item.representedObject as? String, let format = TextFormat(rawValue: raw) {
                byFormat[format] = item
            }
        }
        return (delegate, byFormat, items.first { $0.action == #selector(AppDelegate.pasteMatchingStyle(_:)) }!)
    }

    private func fontTraits(_ id: ModelID) -> NSFontTraitMask {
        guard let name = textKind(id)?["font"]?.stringValue, let font = NSFont(name: name, size: 12) else { return [] }
        return NSFontManager.shared.traits(of: font)
    }

    /// With nothing being edited the Format items and Paste and Match Style are there but off, and their
    /// keys do nothing; with the Text tab's area editing, Bigger, Smaller, Bold and the alignments restyle the
    /// cue and each is one undo step; Show Mode turns them off again.
    func testFormatItemsAreOffUntilATextCueIsBeingEdited() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let menu = formatMenu()
        XCTAssertEqual(Set(menu.format.keys), Set(TextFormat.allCases), "every Format item is on the menu")
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView), "the cue list has the keys")
        for (format, item) in menu.format { XCTAssertFalse(menu.delegate.validateMenuItem(item), "\(format)") }
        XCTAssertFalse(menu.delegate.validateMenuItem(menu.pasteMatch))
        let before = textKind(id)
        for (_, item) in menu.format { menu.delegate.formatText(item) }
        menu.delegate.pasteMatchingStyle(nil)
        await Task.yield()
        XCTAssertEqual(textKind(id), before, "their shortcuts change nothing")

        // Editing the Text tab's area: on, except Underline (a Text cue holds none) and Paste Style (nothing copied).
        XCTAssertTrue(window.makeFirstResponder(textPanel.textView))
        for (format, item) in menu.format {
            // Paste Style once a style is copied (an earlier test may have copied one).
            let expected = format != .underline && (format != .pasteStyle || TextStyleBoard.shared.copied != nil)
            XCTAssertEqual(menu.delegate.validateMenuItem(item), expected, "\(format)")
        }
        XCTAssertTrue(menu.delegate.validateMenuItem(menu.pasteMatch))
        let size = try XCTUnwrap(textKind(id)?["font_size"]?.doubleValue)
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bigger]))
        await soon("Bigger") { (self.textKind(id)?["font_size"]?.doubleValue ?? 0) > size }
        let bigger = try XCTUnwrap(textKind(id)?["font_size"]?.doubleValue)
        XCTAssertGreaterThan(bigger, size)
        menu.delegate.formatText(try XCTUnwrap(menu.format[.smaller]))
        await soon("Smaller") { self.textKind(id)?["font_size"]?.doubleValue == size }
        XCTAssertTrue(fontTraits(id).contains(.boldFontMask), "a new Text cue is bold")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bold]))
        await soon("Bold toggled off") { !self.fontTraits(id).contains(.boldFontMask) }
        menu.delegate.formatText(try XCTUnwrap(menu.format[.italic]))
        await soon("Italic") { self.fontTraits(id).contains(.italicFontMask) }
        menu.delegate.formatText(try XCTUnwrap(menu.format[.alignRight]))
        await soon("Align Right") { self.textKind(id)?["align"]?.stringValue == "right" }
        XCTAssertEqual(textPanel.alignment.selectedSegment, 3, "the control shows it")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.alignLeft]))
        await soon("Align Left") { self.textKind(id)?["align"]?.stringValue == "left" }
        _ = await store.undo()
        await soon("undo reverts the alignment") { self.textKind(id)?["align"]?.stringValue == "right" }

        wc.setShowMode(true)
        for (format, item) in menu.format {
            XCTAssertFalse(menu.delegate.validateMenuItem(item), "\(format) in Show Mode")
        }
        XCTAssertFalse(menu.delegate.validateMenuItem(menu.pasteMatch))
    }

    /// Copy Style on one Text cue, Paste Style on another: the second takes the first's font, size, colour and
    /// alignment and keeps its own words.
    func testCopyStyleAndPasteStyleCarryAStyleButNotTheWords() async throws {
        try await openNewWorkspace()
        let first = try await addTextCue()
        try typeText("First")
        textPanel.apply(font: try XCTUnwrap(NSFont(name: "Menlo-Regular", size: 90)))
        setColour(textPanel.colourWell, 1, 0.5, 0)
        textPanel.alignment.selectedSegment = 3
        send(textPanel.alignment)
        await soon("the first cue is styled") {
            let k = self.textKind(first)
            return k?["font"]?.stringValue == "Menlo-Regular" && k?["text_colour"]?.stringValue == "#ff8000"
                && k?["align"]?.stringValue == "right" && k?["text"]?.stringValue == "First"
        }
        let menu = formatMenu()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(textPanel.textView))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.copyStyle]))
        let second = try await addTextCue()
        XCTAssertNotEqual(second, first)
        try typeText("Second")
        await soon("the second cue's words") { self.textKind(second)?["text"]?.stringValue == "Second" }
        XCTAssertTrue(window.makeFirstResponder(textPanel.textView))
        XCTAssertTrue(menu.delegate.validateMenuItem(try XCTUnwrap(menu.format[.pasteStyle])), "a style is copied")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.pasteStyle]))
        await soon("the second cue has the first's style") {
            let k = self.textKind(second)
            return k?["font"]?.stringValue == "Menlo-Regular" && k?["font_size"]?.doubleValue == 90
                && k?["text_colour"]?.stringValue == "#ff8000" && k?["align"]?.stringValue == "right"
        }
        XCTAssertEqual(textKind(second)?["text"]?.stringValue, "Second", "its own words")
        XCTAssertEqual(textKind(first)?["text"]?.stringValue, "First")
    }

    /// Show Colors opens the colour panel and a colour picked in it is the cue's text colour and nothing else;
    /// Show Fonts opens the font panel.
    func testShowColorsAndShowFontsRestyleOnlyTheirOwnField() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let menu = formatMenu()
        // Both panels are made once for the process; shown here, they are put away for the next test.
        addTeardownBlock { @MainActor in
            NSColorPanel.shared.close()
            NSFontPanel.shared.close()
        }
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(textPanel.textView))
        let before = try XCTUnwrap(textKind(id))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.showColours]))
        XCTAssertTrue(NSColorPanel.shared.isVisible)
        SelectionColour.shared.changed(colourPanel(0, 1, 0))
        await soon("the colour") { self.textKind(id)?["text_colour"]?.stringValue == "#00ff00" }
        let after = try XCTUnwrap(textKind(id))
        for key in ["font", "font_size", "align", "text", "background", "width"] {
            XCTAssertEqual(after[key], before[key], key)
        }
        menu.delegate.formatText(try XCTUnwrap(menu.format[.showFonts]))
        XCTAssertTrue(NSFontPanel.shared.isVisible)
    }

    /// Paste and Match Style in a Text cue's area takes the pasteboard's words in the cue's own style, with no
    /// foreign font or colour; in notes the same item pastes the plain words.
    func testPasteAndMatchStyleTakesTheWordsInTheFieldsOwnStyle() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let menu = formatMenu()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(textPanel.textView))
        textPanel.textView.selectAll(nil)
        let styled = NSMutableAttributedString(string: "Pasted words")
        styled.addAttributes(
            [.font: NSFont(name: "Courier", size: 31) ?? .systemFont(ofSize: 31), .foregroundColor: NSColor.red],
            range: NSRange(location: 0, length: styled.length))
        let board = NSPasteboard.general
        board.clearContents()
        board.writeObjects([styled])
        menu.delegate.pasteMatchingStyle(nil)
        await soon("the words reached the cue") { self.textKind(id)?["text"]?.stringValue == "Pasted words" }
        let storage = try XCTUnwrap(textPanel.textView.textStorage)
        let attributes = storage.attributes(at: 0, effectiveRange: nil)
        XCTAssertEqual((attributes[.font] as? NSFont)?.familyName, textPanel.spec.drawnFont().familyName)
        XCTAssertNotEqual((attributes[.foregroundColor] as? NSColor)?.usingColorSpace(.sRGB), NSColor.red)
        XCTAssertEqual(textKind(id)?["font"]?.stringValue, "Helvetica-Bold", "the cue's style is untouched")
        // Notes: the same item, plain words.
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        let notes = wc.inspector.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        notes.string = ""
        menu.delegate.pasteMatchingStyle(nil)
        XCTAssertEqual(notes.string, "Pasted words")
    }

    /// Duplicate and Paste Cue Properties carry the Text cue's settings: a copy has them all, and the Text category
    /// of the sheet sets text and style on another Text cue.
    func testDuplicateAndPastePropertiesCarryATextCuesSettings() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        await send(
            .setProperty(
                id,
                .kindFields([
                    "text": .string("Carried"), "font_size": .double(55), "text_colour": .string("#ff0000"),
                    "background": .string("#00ff00"), "align": .string("left"), "width": .double(500),
                ])), "settings")
        let second = try await addTextCue()
        XCTAssertNotEqual(second, id)
        let source = try XCTUnwrap(store.model?.cue(id))
        let target = try XCTUnwrap(store.model?.cue(second))
        let offered = PasteProperty.offered(from: source, to: [target])
        XCTAssertTrue(offered.contains { $0.category == .text }, "the Text category is offered")
        XCTAssertTrue(offered.contains { $0.category == .geometry })
        let commands = PasteProperty.commands([.textStyle], from: source, to: [target])
        guard let command = Command.transaction(commands) else { return XCTFail("no commands") }
        await send(command, "paste")
        await soon("carried") {
            let k = self.textKind(second)
            return k?["text"]?.stringValue == "Carried" && k?["font_size"]?.doubleValue == 55
                && k?["background"]?.stringValue == "#00ff00" && k?["width"]?.doubleValue == 500
        }
        // Copy and paste of the cue itself: the copy has every setting.
        let board = NSPasteboard.withUniqueName()
        wc.editor.pasteboard = board
        wc.cueList.pasteboard = board
        let before = Set(wc.cueList.roots.map(\.id))
        _ = await wc.editor.copySelection(of: [id])
        await wc.editor.paste(after: [id])
        await soon("the copy is added") { self.wc.cueList.roots.count == before.count + 1 }
        let copy = try XCTUnwrap(wc.cueList.roots.map(\.id).first { !before.contains($0) })
        XCTAssertEqual(textKind(copy), textKind(id), "text, style, width and geometry are carried")
        XCTAssertEqual(textKind(copy)?["width"]?.doubleValue, 500)
    }

    // MARK: Flow: Edit > Format on selected characters (notes and Text cues)

    /// The attributes drawn at `index` of `view`.
    private func drawn(_ view: NSTextView, _ index: Int) -> [NSAttributedString.Key: Any] {
        view.textStorage?.attributes(at: index, effectiveRange: nil) ?? [:]
    }

    private func drawnFont(_ view: NSTextView, _ index: Int) -> NSFont? { drawn(view, index)[.font] as? NSFont }

    private func traits(_ view: NSTextView, _ index: Int) -> NSFontTraitMask {
        drawnFont(view, index).map { NSFontManager.shared.traits(of: $0) } ?? []
    }

    private func underlined(_ view: NSTextView, _ index: Int) -> Bool {
        ((drawn(view, index)[.underlineStyle] as? Int) ?? 0) != 0
    }

    /// A cue's notes' styled parts, every number a double.
    private func notesRuns(_ id: ModelID) -> [JSONValue] {
        StyledText.canonical(store.model?.cue(id)?.raw["notes_runs"]?.arrayValue ?? [])
    }

    /// A Text cue's styled parts, every number a double.
    private func textRuns(_ id: ModelID) -> [JSONValue] {
        StyledText.canonical(textKind(id)?["runs"]?.arrayValue ?? [])
    }

    /// Types `text` as a cue's notes in the inspector's Basics tab and ends the edit, so the cue holds them;
    /// the notes are left with the keys.
    private func typeNotes(_ id: ModelID, _ text: String) async throws -> NotesTextView {
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        let notes = wc.inspector.notesView
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(notes))
        notes.selectAll(nil)
        notes.insertText(text, replacementRange: notes.selectedRange())
        XCTAssertTrue(window.makeFirstResponder(nil))
        await soon("the notes reached the cue") { self.store.model?.cue(id)?.raw["notes"]?.stringValue == text }
        XCTAssertTrue(window.makeFirstResponder(notes))
        return notes
    }

    /// Editing a cue's notes with text selected: Bigger and Smaller change the selected text's size, and Bold,
    /// Italic and Underline toggle on the selection, visible in the notes at once; the cue keeps them when the
    /// edit ends, and undo takes them away again.
    func testEditingNotesWithTextSelectedFormatItemsRestyleTheSelection() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let notes = try await typeNotes(id, "Loud then soft")
        let menu = formatMenu()
        notes.setSelectedRange(NSRange(location: 0, length: 4))
        for format in [TextFormat.bold, .italic, .underline, .bigger, .smaller, .showFonts, .showColours, .copyStyle] {
            XCTAssertTrue(menu.delegate.validateMenuItem(try XCTUnwrap(menu.format[format])), "\(format) in notes")
        }
        for format in [TextFormat.alignLeft, .alignCentre, .alignRight] {
            XCTAssertFalse(
                menu.delegate.validateMenuItem(try XCTUnwrap(menu.format[format])), "notes have no \(format)")
        }
        let plain = try XCTUnwrap(drawnFont(notes, 0)).pointSize
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bigger]))
        XCTAssertGreaterThan(try XCTUnwrap(drawnFont(notes, 0)).pointSize, plain, "the selection is bigger at once")
        XCTAssertEqual(drawnFont(notes, 5)?.pointSize, plain, "the rest is not")
        XCTAssertEqual(notes.selectedRange(), NSRange(location: 0, length: 4), "the same characters stay selected")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.smaller]))
        XCTAssertEqual(drawnFont(notes, 0)?.pointSize, plain)
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bold]))
        XCTAssertTrue(traits(notes, 0).contains(.boldFontMask))
        XCTAssertFalse(traits(notes, 5).contains(.boldFontMask))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.italic]))
        XCTAssertTrue(traits(notes, 3).contains(.italicFontMask))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.underline]))
        XCTAssertTrue(underlined(notes, 0))
        XCTAssertFalse(underlined(notes, 4))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bold]))
        XCTAssertFalse(traits(notes, 0).contains(.boldFontMask), "Bold again takes it off")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bigger]))
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await soon("the cue holds the styled part") {
            self.notesRuns(id) == [
                .object([
                    "start": .double(0), "length": .double(4), "italic": .bool(true), "underline": .bool(true),
                    "font_size": .double(14),
                ])
            ]
        }
        XCTAssertEqual(store.model?.cue(id)?.raw["notes"]?.stringValue, "Loud then soft", "the words are kept")
        _ = await store.undo()
        await soon("undo takes the style away") { self.notesRuns(id).isEmpty }
        XCTAssertFalse(underlined(notes, 0), "and the notes show it")
        XCTAssertEqual(notes.string, "Loud then soft")
        _ = await store.redo()
        await soon("redo brings it back") { !self.notesRuns(id).isEmpty }
        XCTAssertTrue(underlined(notes, 0))
    }

    /// Editing a Text cue's text with a range selected: Bigger, Smaller and Bold restyle that range, the
    /// alignment items the cue (all its text shares one), the preview shows the change, and undo reverts it.
    func testEditingATextCuesTextWithARangeSelectedFormatRestylesThatRange() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeText("Big small")
        await soon("the words") { self.textKind(id)?["text"]?.stringValue == "Big small" }
        let view = textPanel.textView
        view.setSelectedRange(NSRange(location: 0, length: 3))
        let menu = formatMenu()
        XCTAssertTrue(menu.delegate.validateMenuItem(try XCTUnwrap(menu.format[.underline])), "a range can underline")
        let readout = textPanel.sizeLabel.stringValue
        let size = try XCTUnwrap(textKind(id)?["font_size"]?.doubleValue)
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bigger]))
        await soon("the range is bigger") {
            self.textRuns(id).first?["font_size"]?.doubleValue ?? 0 > size
                && self.textRuns(id).first?["length"]?.doubleValue == 3
        }
        XCTAssertEqual(textKind(id)?["font_size"]?.doubleValue, size, "the cue's own size is untouched")
        XCTAssertGreaterThan(
            try XCTUnwrap(drawnFont(view, 0)).pointSize, try XCTUnwrap(drawnFont(view, 4)).pointSize,
            "the preview draws the range bigger")
        XCTAssertNotEqual(textPanel.sizeLabel.stringValue, readout, "and the picture grows")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.smaller]))
        await soon("Smaller") { self.textRuns(id).isEmpty }
        XCTAssertEqual(textPanel.sizeLabel.stringValue, readout)
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bold]))
        await soon("Bold toggled off on the range (a new Text cue is bold)") {
            self.textRuns(id).first?["font"]?.stringValue == "Helvetica"
        }
        XCTAssertFalse(traits(view, 0).contains(.boldFontMask))
        XCTAssertTrue(traits(view, 4).contains(.boldFontMask), "the rest stays bold")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.alignRight]))
        await soon("Align Right is the cue's") { self.textKind(id)?["align"]?.stringValue == "right" }
        XCTAssertEqual(textRuns(id).count, 1, "the range keeps its style")
        XCTAssertEqual(textKind(id)?["text"]?.stringValue, "Big small")
        _ = await store.undo()
        await soon("undo: the alignment") { self.textKind(id)?["align"]?.stringValue != "right" }
        _ = await store.undo()
        await soon("undo: the bold") { self.textRuns(id).isEmpty }
        XCTAssertTrue(traits(view, 0).contains(.boldFontMask), "the preview shows it undone")
        _ = await store.undo()
        await soon("undo: Smaller") { self.textRuns(id).first?["font_size"] != nil }
        XCTAssertGreaterThan(try XCTUnwrap(drawnFont(view, 0)).pointSize, try XCTUnwrap(drawnFont(view, 4)).pointSize)
        XCTAssertEqual(textKind(id)?["text"]?.stringValue, "Big small")
    }

    /// Copy Style on styled text, then Paste Style with another range selected, in a Text cue and in notes:
    /// the second range takes the first's font, size and colour but keeps its own words.
    func testCopyStyleThenPasteStyleOnAnotherRangeTakesTheStyleNotTheWords() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeText("First second")
        await soon("the words") { self.textKind(id)?["text"]?.stringValue == "First second" }
        let view = textPanel.textView
        let menu = formatMenu()
        view.setSelectedRange(NSRange(location: 0, length: 5))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bigger]))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.showColours]))
        SelectionColour.shared.changed(colourPanel(1, 0.5, 0))
        await soon("the first word is styled") {
            self.textRuns(id).first?["colour"]?.stringValue == "#ff8000"
        }
        XCTAssertEqual(textKind(id)?["text_colour"]?.stringValue, "#ffffff", "the cue's own colour is untouched")
        let styled = try XCTUnwrap(textRuns(id).first)
        menu.delegate.formatText(try XCTUnwrap(menu.format[.copyStyle]))
        view.setSelectedRange(NSRange(location: 6, length: 6))
        XCTAssertTrue(menu.delegate.validateMenuItem(try XCTUnwrap(menu.format[.pasteStyle])), "a style is copied")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.pasteStyle]))
        await soon("the second word took the style") { self.textRuns(id).count == 2 }
        var second = try XCTUnwrap(textRuns(id).last?.objectValue)
        XCTAssertEqual(second["start"], .double(6))
        XCTAssertEqual(second["length"], .double(6))
        second["start"] = styled["start"]
        second["length"] = styled["length"]
        XCTAssertEqual(JSONValue.object(second), styled, "font, size and colour as the first word's")
        XCTAssertEqual(textKind(id)?["text"]?.stringValue, "First second", "its own words")

        // In notes: the copied style on a range of them.
        let notes = try await typeNotes(id, "Some notes")
        notes.setSelectedRange(NSRange(location: 5, length: 5))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.pasteStyle]))
        XCTAssertEqual(
            (drawn(notes, 5)[.foregroundColor] as? NSColor).map(TextSpec.hex), "#ff8000", "the copied colour")
        XCTAssertEqual(drawnFont(notes, 5)?.familyName, "Helvetica", "and font")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await soon("the notes keep it") { self.notesRuns(id).first?["colour"]?.stringValue == "#ff8000" }
        XCTAssertEqual(notesRuns(id).first?["start"], .double(5))
        XCTAssertEqual(notesRuns(id).first?["font_size"], second["font_size"], "the copied size")
        XCTAssertEqual(store.model?.cue(id)?.raw["notes"]?.stringValue, "Some notes", "the notes' own words")
    }

    private func colourPanel(_ r: Double, _ g: Double, _ b: Double) -> NSColorPanel {
        let panel = NSColorPanel.shared
        panel.color = NSColor(srgbRed: r, green: g, blue: b, alpha: 1)
        return panel
    }

    /// A font panel pick: the font manager adds `trait` and tells `view`, as the panel does.
    private func pickInFontPanel(_ trait: NSFontTraitMask, for view: NSTextView) {
        let manager = NSFontManager.shared
        let pick = NSMenuItem()
        pick.tag = Int(trait.rawValue)
        manager.target = view
        manager.addFontTrait(pick)
        manager.target = nil
    }

    /// Show Fonts and Show Colors open the system font and colour panels; picking a font or colour in them
    /// changes the selected text and nothing else, in a Text cue and in notes.
    func testShowFontsAndShowColorsChangeOnlyTheSelectedText() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeText("Plain picked")
        await soon("the words") { self.textKind(id)?["text"]?.stringValue == "Plain picked" }
        let before = try XCTUnwrap(textKind(id))
        let view = textPanel.textView
        let menu = formatMenu()
        view.setSelectedRange(NSRange(location: 6, length: 6))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.showFonts]))
        XCTAssertTrue(NSFontPanel.shared.isVisible, "the font panel is open")
        pickInFontPanel(.italicFontMask, for: view)
        await soon("the picked font is the range's") { self.textRuns(id).first?["start"] == .double(6) }
        XCTAssertTrue(traits(view, 6).contains(.italicFontMask))
        XCTAssertFalse(traits(view, 0).contains(.italicFontMask), "the rest is not")
        menu.delegate.formatText(try XCTUnwrap(menu.format[.showColours]))
        XCTAssertTrue(NSColorPanel.shared.isVisible, "the colour panel is open")
        SelectionColour.shared.changed(colourPanel(0, 1, 0))
        await soon("the picked colour is the range's") { self.textRuns(id).first?["colour"]?.stringValue == "#00ff00" }
        XCTAssertEqual(textRuns(id).count, 1)
        XCTAssertEqual(textRuns(id).first?["length"], .double(6))
        let after = try XCTUnwrap(textKind(id))
        for key in ["font", "font_size", "text_colour", "align", "text", "background", "width"] {
            XCTAssertEqual(after[key], before[key], "the cue's own \(key)")
        }

        // Notes: the same two panels act on the selected notes.
        let notes = try await typeNotes(id, "Calm words")
        notes.setSelectedRange(NSRange(location: 0, length: 4))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.showFonts]))
        pickInFontPanel(.boldFontMask, for: notes)
        XCTAssertTrue(traits(notes, 0).contains(.boldFontMask))
        XCTAssertFalse(traits(notes, 5).contains(.boldFontMask))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.showColours]))
        SelectionColour.shared.changed(colourPanel(0, 0, 1))
        XCTAssertEqual((drawn(notes, 0)[.foregroundColor] as? NSColor).map(TextSpec.hex), "#0000ff")
        XCTAssertNotEqual((drawn(notes, 5)[.foregroundColor] as? NSColor).map(TextSpec.hex), "#0000ff")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await soon("the notes keep both") {
            self.notesRuns(id) == [
                .object(["start": .double(0), "length": .double(4), "bold": .bool(true), "colour": .string("#0000ff")])
            ]
        }
        XCTAssertEqual(textKind(id)?["runs"], after["runs"], "the Text cue is as it was")
        XCTAssertEqual(textRuns(id).count, 1)
    }

    /// Styled text copied from another app: Paste and Match Style brings the words in the field's own style,
    /// with no foreign font or colour; plain Paste of the same keeps its styling (notes and a Text cue).
    func testPasteAndMatchStyleDropsForeignStylingAndPasteKeepsIt() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        let menu = formatMenu()
        let styled = NSMutableAttributedString(string: "Pasted words")
        styled.addAttributes(
            [
                .font: try XCTUnwrap(NSFont(name: "Courier", size: 31)),
                .foregroundColor: NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1),
            ], range: NSRange(location: 0, length: styled.length))
        let board = NSPasteboard.general
        board.clearContents()
        board.writeObjects([styled])
        let notes = try await typeNotes(id, "")
        menu.delegate.pasteMatchingStyle(nil)
        XCTAssertEqual(notes.string, "Pasted words")
        XCTAssertNotEqual(drawnFont(notes, 0)?.familyName, "Courier", "no foreign font")
        XCTAssertTrue(notes.styledRuns.isEmpty, "nothing styled apart from the notes' own style")
        notes.selectAll(nil)
        notes.paste(nil)
        XCTAssertEqual(drawnFont(notes, 0)?.familyName, "Courier", "plain Paste keeps the font")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await soon("the notes keep the pasted style") {
            let run = self.notesRuns(id).first
            return run?["font"]?.stringValue == "Courier" && run?["colour"]?.stringValue == "#ff0000"
                && run?["font_size"]?.doubleValue == 31
        }

        // A Text cue: plain Paste keeps the pasted style on those words (Paste and Match Style is in
        // testPasteAndMatchStyleTakesTheWordsInTheFieldsOwnStyle).
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "text")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(textPanel.textView))
        textPanel.textView.selectAll(nil)
        textPanel.textView.paste(nil)
        await soon("the cue keeps the pasted style") {
            self.textKind(id)?["text"]?.stringValue == "Pasted words"
                && self.textRuns(id).first?["font"]?.stringValue == "Courier"
                && self.textRuns(id).first?["colour"]?.stringValue == "#ff0000"
        }
        XCTAssertEqual(textRuns(id).first?["length"], .double(12))
    }

    /// With the cue list focused, the Format items and Paste and Match Style are off and their shortcuts do
    /// nothing, with no beep; in Show Mode the notes and the Text tab take none of them either.
    func testFormatShortcutsDoNothingWithoutABeepWhenNoTextIsBeingEdited() async throws {
        try await openNewWorkspace()
        let id = try await addTextCue()
        try typeText("Steady")
        await soon("the words") { self.textKind(id)?["text"]?.stringValue == "Steady" }
        let saved = NSApp.mainMenu
        let menu = formatMenu()
        NSApp.mainMenu = MainMenu.make().bar
        defer { NSApp.mainMenu = saved }
        app.isDisabledMenuChord = { menu.delegate.menuItemIsOff(for: $0) }
        // The delegate and the app hold each other through this closure: let go of it.
        defer { app.isDisabledMenuChord = nil }
        let beeps = Counter()
        app.beep = { beeps.count += 1 }
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView), "the cue list has the keys")
        let keyed = (Array(menu.format.values) + [menu.pasteMatch]).filter { !$0.keyEquivalent.isEmpty }
        XCTAssertFalse(keyed.isEmpty)
        let before = try XCTUnwrap(store.model?.cue(id)?.raw)
        for item in keyed {
            let key = item.keyEquivalent
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: item.keyEquivalentModifierMask, timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: key,
                    charactersIgnoringModifiers: key, isARepeat: false, keyCode: 0))
            XCTAssertTrue(menu.delegate.menuItemIsOff(for: KeyChord(key, item.keyEquivalentModifierMask)), item.title)
            XCTAssertNil(app.handleKeyDown(event), "\(item.title): the key is taken, so nothing else beeps")
        }
        await Task.yield()
        XCTAssertEqual(beeps.count, 0, "no beep")
        XCTAssertEqual(store.model?.cue(id)?.raw, before, "nothing changed")

        // Show Mode: neither the notes nor the Text tab take the items.
        wc.setShowMode(true)
        for target: NSView in [wc.inspector.notesView, textPanel.textView] {
            window.makeFirstResponder(target)
            for (format, item) in menu.format {
                XCTAssertFalse(menu.delegate.validateMenuItem(item), "\(format) in Show Mode")
            }
            XCTAssertFalse(menu.delegate.validateMenuItem(menu.pasteMatch))
        }
    }

    /// A styled Text cue and styled notes survive save and reopen with the same sizes and styles, drawn as
    /// before; a cue without styling opens as before, with nothing styled.
    func testAStyledTextCueAndStyledNotesSurviveSaveAndReopen() async throws {
        try await openNewWorkspace()
        let plain = try await addTextCue()
        try typeText("Plain")
        await soon("the plain words") { self.textKind(plain)?["text"]?.stringValue == "Plain" }
        let id = try await addTextCue()
        try typeText("Loud quiet")
        await soon("the words") { self.textKind(id)?["text"]?.stringValue == "Loud quiet" }
        let menu = formatMenu()
        textPanel.textView.setSelectedRange(NSRange(location: 0, length: 4))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bigger]))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.underline]))
        await soon("the text's styled part") { self.textRuns(id).first?["underline"] == .bool(true) }
        let notes = try await typeNotes(id, "Watch the door")
        notes.setSelectedRange(NSRange(location: 10, length: 4))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.italic]))
        menu.delegate.formatText(try XCTUnwrap(menu.format[.bigger]))
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await soon("the notes' styled part") { !self.notesRuns(id).isEmpty }
        let (textRunsBefore, notesRunsBefore) = (textRuns(id), notesRuns(id))
        let readout = textPanel.sizeLabel.stringValue

        let path = engine.folder.appendingPathComponent("styled-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        // The reopened show's window can become key before `open` returns, and the app asks then which window
        // is key: with `doc` still the closed show that is none.
        await assertEventually("the closed show's window goes") { self.app.windows.isEmpty }
        XCTAssertNil(app.keyWindow(), "no window is key between the two")
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        await assertEventually("the window shows the workspace") {
            self.app.windows[self.doc]?.store.model != nil && self.app.windows[self.doc]?.cueList.listID != nil
        }
        XCTAssertEqual(textRuns(id), textRunsBefore, "the text's styled part, as it was")
        XCTAssertEqual(notesRuns(id), notesRunsBefore, "the notes' styled part, as it was")
        XCTAssertNil(textKind(plain)?["runs"], "a plain Text cue has none")
        XCTAssertNil(store.model?.cue(plain)?.raw["notes_runs"], "nor plain notes")
        click(id)
        await soon("shown") { self.wc.inspector.cue?.id == id }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "text")
        XCTAssertEqual(textPanel.sizeLabel.stringValue, readout, "the same picture")
        XCTAssertTrue(underlined(textPanel.textView, 0))
        XCTAssertFalse(underlined(textPanel.textView, 5))
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        let reopened = wc.inspector.notesView
        XCTAssertEqual(reopened.string, "Watch the door")
        XCTAssertTrue(traits(reopened, 10).contains(.italicFontMask))
        XCTAssertFalse(traits(reopened, 0).contains(.italicFontMask))
        click(plain)
        await soon("the plain cue shown") { self.wc.inspector.cue?.id == plain }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "text")
        XCTAssertEqual(textPanel.textView.string, "Plain")
        XCTAssertFalse(underlined(textPanel.textView, 0))
    }
}
