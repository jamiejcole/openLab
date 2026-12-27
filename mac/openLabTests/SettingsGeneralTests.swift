// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// ED-08, PB-02, CL-06: the General page of the workspace settings against the real engine. Each
/// test is one acceptance flow: the box clicked on the page, the user's action in the window, and
/// what the user then sees (the cue's number, the selection and playhead, the GO button).
@MainActor
final class SettingsGeneralTests: XCTestCase {
    typealias H = CueListHarness
    private let intro = H.intro
    private let fade = H.fade
    private func commit(_ sc: WorkspaceSettingsWindowController, _ field: NSTextField) {
        sc.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field))
    }

    var engine: TestEngine!

    override func setUp() async throws { engine = try await TestEngine.start() }
    override func tearDown() async throws { engine?.stop() }

    /// The settings window of `show` (a Demo whose cues `edit` renumbers), its page General.
    private func open(edit: ((URL) throws -> Void)? = nil) async throws -> (Rig, WorkspaceSettingsWindowController) {
        let rig = try await Rig.open("Demo", on: engine, edit: edit)
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        sc.show(page: .general)
        return (rig, sc)
    }

    /// Clicks `box` as the user does and waits for the engine's answer to show on the page.
    private func click(_ box: NSButton, until switchOf: WorkspaceSwitch, _ rig: Rig, is on: Bool) async {
        box.performClick(nil)
        await assertEventually("\(switchOf) is \(on)") { rig.store.isOn(switchOf) == on }
    }

    private func numbers(_ rig: Rig) -> [ModelID: String?] {
        var out: [ModelID: String?] = [:]
        func walk(_ cues: [Cue]) {
            for cue in cues {
                out[cue.id] = cue.raw["number"]?.stringValue
                walk(cue.children)
            }
        }
        walk(rig.store.model?.cueLists.flatMap(\.cues) ?? [])
        return out
    }

    /// The Demo show with its Intro numbered 2, its Fade none and the group 3 (children unnumbered).
    private func numbered(_ url: URL) throws {
        try editShow(url.appendingPathComponent("Demo.openlab")) { ws in
            guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue else { return }
            for i in cues.indices {
                switch cues[i]["id"]?.stringValue {
                case H.intro.raw: cues[i].set("number", .string("2"))
                case H.group.raw:
                    cues[i].set("number", .string("3"))
                    if var kind = cues[i]["kind"], var children = kind["children"]?.arrayValue {
                        for c in children.indices { children[c].set("number", .null) }
                        kind.set("children", .array(children))
                        cues[i].set("kind", kind)
                    }
                default: break
                }
            }
            lists[0].set("cues", .array(cues))
            ws.set("cue_lists", .array(lists))
        }
    }

    // MARK: Auto-number

    /// Checklist: auto-number unticked → a new cue has no number.
    func testAutoNumberUntickedANewCueHasNoNumber() async throws {
        let (rig, sc) = try await open()
        let h = try await H(collapsed: false, rig: rig)
        let editor = CueEditor(store: rig.store, cueList: h.vc)
        XCTAssertEqual(sc.autoNumberCheck.state, .on, "a workspace numbers by default")
        await click(sc.autoNumberCheck, until: .autoNumberNewCues, rig, is: false)
        h.vc.select([intro])
        let added = await editor.add(.memo)
        let new = try XCTUnwrap(added)
        XCTAssertNil(try XCTUnwrap(numbers(rig)[new]), "no number")
        XCTAssertEqual(h.vc.node(new)?.cue.raw["number"], .null)
    }

    /// Checklist: auto-number ticked with step 1 between cues 2 and 3 → the new cue is 2.5; cues made
    /// by paste are not numbered.
    func testAutoNumberTickedBetweenCues2And3TheNewCueIs2Point5AndAPasteIsNotNumbered() async throws {
        let (rig, sc) = try await open(edit: numbered)
        let h = try await H(collapsed: false, rig: rig)
        let editor = CueEditor(store: rig.store, cueList: h.vc)
        XCTAssertEqual(sc.autoNumberCheck.state, .on)
        XCTAssertEqual(sc.autoNumberField.stringValue, "1", "the step")
        h.vc.select([intro])
        let added = await editor.add(.memo)
        let new = try XCTUnwrap(added)
        XCTAssertEqual(try XCTUnwrap(numbers(rig)[new]), "2.5")
        // A copy of it pasted after the Intro takes no number of its own.
        h.vc.select([new])
        let copied = await editor.copySelection()
        XCTAssertTrue(copied)
        h.vc.select([intro])
        let before = Set(numbers(rig).keys)
        await editor.paste()
        await assertEventually("the paste landed") { self.numbers(rig).count == before.count + 1 }
        let pasted = try XCTUnwrap(Set(numbers(rig).keys).subtracting(before).first)
        XCTAssertNil(try XCTUnwrap(numbers(rig)[pasted]), "a paste is not auto-numbered")
        // The step is typed on the page and the engine keeps it.
        sc.autoNumberField.stringValue = "5"
        commit(sc, sc.autoNumberField)
        await assertEventually("the step is 5") { rig.store.model?.settings["auto_number_increment"]?.doubleValue == 5 }
    }

    /// The flash never outlives the protection: with its own timer far off, the end of the protection
    /// still takes both the border and the red behind the button away.
    func testTheEndOfProtectionTakesTheBorderAndTheFlashAway() async throws {
        let (rig, sc) = try await open()
        let wc = WorkspaceWindowController(store: rig.store)
        addTeardownBlock { @MainActor in wc.window?.close() }
        wc.onGo = { Task { _ = await rig.store.go(list: ModelID(H.list)) } }
        sc.goIntervalField.stringValue = "1"
        commit(sc, sc.goIntervalField)
        await assertEventually { sc.model.minGoInterval == 1 }
        let masthead = wc.masthead
        masthead.scheduleFlashEnd = { _, _ in }  // its own timer never fires
        masthead.goButton.performClick(nil)
        await assertEventually("the border shows") { masthead.goProtectionShown }
        masthead.goButton.performClick(nil)
        await assertEventually("the area flashed") { masthead.goFlashes == 1 }
        XCTAssertEqual(masthead.goFlash.alphaValue, 1)
        try await rig.advance(1.5)
        await assertEventually("the protection ended") { !masthead.goProtectionShown }
        XCTAssertEqual(masthead.goButton.layer?.borderWidth, 3)
        XCTAssertEqual(masthead.goFlash.alphaValue, 0, "the flash went with it")
    }

    // MARK: Autosave and backups

    /// Flow "Autosave on/off stays per workspace": the box is on this page, kept in the show; the
    /// interval is not on it (it is an application preference).
    func testAutosaveIsABoxOnThePageAndItsIntervalIsNot() async throws {
        let (rig, sc) = try await open()
        XCTAssertEqual(sc.autosaveCheck.state, .on)
        func texts(_ view: NSView) -> [String] {
            ((view as? NSTextField).map { [$0.stringValue] } ?? []) + view.subviews.flatMap(texts)
        }
        let page = texts(try XCTUnwrap(sc.tabs.tabViewItems.first { $0.identifier as? String == "files" }?.view))
        XCTAssertFalse(page.contains { $0.contains("seconds") && $0.contains("utosave") }, "\(page)")
        await click(sc.autosaveCheck, until: .autosave, rig, is: false)
        XCTAssertEqual(sc.autosaveCheck.state, .off)
        await click(sc.autosaveCheck, until: .autosave, rig, is: true)
    }

    /// The three backup boxes are on the page and stored in the show; all start ticked.
    func testTheBackupBoxesAreStoredInTheShow() async throws {
        let (rig, sc) = try await open()
        for (box, item) in [
            (sc.backupAutoCheck, WorkspaceSwitch.backupAutomatically), (sc.backupBeforeCheck, .backupBeforeSaving),
            (sc.rotateCheck, .rotateBackups),
        ] {
            XCTAssertEqual(box.state, .on)
            await click(box, until: item, rig, is: false)
            XCTAssertEqual(rig.store.model?.settings[item.rawValue], .bool(false))
        }
    }

    /// Flow "Reveal backups and size": before the workspace is saved the button is off; once it
    /// is, the size reads zero until a backup exists, then the folder's size, and the button shows
    /// the backups folder in Finder (the show file's folder before there is one).
    func testRevealBackupsShowsTheFolderAndItsSize() async throws {
        let (rig, sc) = try await open()
        var revealed: [[URL]] = []
        sc.revealInFinder = { revealed.append($0) }
        XCTAssertTrue(sc.revealBackupsButton.isEnabled == (sc.model.showFileURL != nil))
        let file = try XCTUnwrap(sc.model.showFileURL, "the Demo show is a saved file")
        let folder = try XCTUnwrap(sc.model.backupsFolder)
        XCTAssertEqual(folder.lastPathComponent, file.deletingPathExtension().lastPathComponent + " backups")
        await sc.model.refreshBackupsSize()
        sc.redraw()
        XCTAssertEqual(sc.backupsSizeLabel.stringValue, String(format: loc("settings.general.backupsSize"), "0 bytes"))
        sc.revealBackupsButton.performClick(nil)
        XCTAssertEqual(revealed, [[file]], "no folder yet: the show file is revealed")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try Data(count: 3000).write(to: folder.appendingPathComponent("20200101-000000-000.openlab"))
        addTeardownBlock { try? FileManager.default.removeItem(at: folder) }
        await sc.model.refreshBackupsSize()
        sc.redraw()
        XCTAssertEqual(sc.model.backupsSize, 3000)
        XCTAssertNotEqual(
            sc.backupsSizeLabel.stringValue, String(format: loc("settings.general.backupsSize"), "0 bytes"))
        sc.revealBackupsButton.performClick(nil)
        XCTAssertEqual(revealed.last, [folder])
        _ = rig
    }

    // MARK: Lock playhead

    /// Checklist: "lock playhead to selection" on → selecting a row moves the playhead and moving the
    /// playhead moves the selection; off → they move apart.
    func testLockPlayheadOnTheyMoveTogetherOffTheyMoveApart() async throws {
        let (rig, sc) = try await open()
        let h = try await H(collapsed: false, rig: rig)
        // The engine's head: a click draws the playhead on its row at once, ahead of the engine.
        let head: () -> ModelID? = { rig.store.engineHeads[ModelID(H.list)] }
        XCTAssertEqual(sc.lockPlayheadCheck.state, .on)
        h.vc.selectAsUser([fade])
        await assertEventually("the playhead went to the selection") { head() == self.fade }
        guard case .success = await rig.store.transport(.setPlayhead(list: ModelID(H.list), cue: intro)) else {
            return XCTFail("set_playhead")
        }
        await assertEventually("the selection followed the playhead") { h.vc.selectedIDs() == [self.intro] }

        await click(sc.lockPlayheadCheck, until: .lockPlayhead, rig, is: false)
        h.vc.selectAsUser([fade])
        try await rig.advance(0.05)
        XCTAssertEqual(head(), intro, "selecting moved only the selection")
        XCTAssertEqual(rig.store.playheads[ModelID(H.list)], intro, "the shown playhead did not move either")
        XCTAssertEqual(h.vc.selectedIDs(), [fade])
        guard case .success = await rig.store.transport(.setPlayhead(list: ModelID(H.list), cue: H.group)) else {
            return XCTFail("set_playhead")
        }
        await assertEventually("the playhead moved") { head() == H.group }
        try await rig.advance(0.05)
        XCTAssertEqual(h.vc.selectedIDs(), [fade], "the playhead moved only the playhead")

        await click(sc.lockPlayheadCheck, until: .lockPlayhead, rig, is: true)
        h.vc.selectAsUser([intro])
        await assertEventually("locked again: the playhead follows the selection") { head() == self.intro }
    }

    // MARK: Double-GO protection

    /// Checklist: a time above zero → after a GO the GO button shows a border until the time passes,
    /// and a GO inside it flashes the area and starts nothing; the first GO after it is accepted.
    func testDoubleGoProtectionBordersTheGoButtonAndAGoInsideItFlashesAndStartsNothing() async throws {
        let (rig, sc) = try await open()
        let wc = WorkspaceWindowController(store: rig.store)
        addTeardownBlock { @MainActor in wc.window?.close() }
        wc.onGo = { Task { _ = await rig.store.go(list: ModelID(H.list)) } }
        // The engine's head: a click draws the playhead on its row at once, ahead of the engine.
        let head: () -> ModelID? = { rig.store.engineHeads[ModelID(H.list)] }
        sc.goIntervalField.stringValue = "1"
        commit(sc, sc.goIntervalField)
        await assertEventually("the interval is stored") { sc.model.minGoInterval == 1 }
        let masthead = wc.masthead
        var pending: [DispatchWorkItem] = []
        masthead.scheduleFlashEnd = { _, work in pending.append(work) }
        XCTAssertFalse(masthead.goProtectionShown)

        masthead.goButton.performClick(nil)
        await assertEventually("the playhead moved on") { head() == self.fade }
        try await rig.advance(0.05)
        await assertEventually("the border shows") { masthead.goProtectionShown }
        XCTAssertEqual(masthead.goButton.layer?.borderWidth, 4)

        masthead.goButton.performClick(nil)
        await assertEventually("the area flashed") { masthead.goFlashes == 1 }
        XCTAssertEqual(masthead.goFlash.alphaValue, 1, "the flash is drawn")
        XCTAssertEqual(pending.count, 1, "its end was scheduled")
        for work in pending { work.perform() }
        XCTAssertEqual(masthead.goFlash.alphaValue, 0, "the flash clears when its time is up")
        try await rig.advance(0.2)
        XCTAssertEqual(head(), fade, "a GO inside the time started nothing and moved nothing")
        XCTAssertTrue(masthead.goProtectionShown, "the ignored GO neither ended nor extended it")

        try await rig.advance(1.0)
        await assertEventually("the border is gone") { !masthead.goProtectionShown }
        XCTAssertEqual(masthead.goButton.layer?.borderWidth, 3)
        masthead.goButton.performClick(nil)
        await assertEventually("a GO after the time is accepted") { head() == H.group }
        XCTAssertEqual(masthead.goFlashes, 1)
    }

    // MARK: Start cues (open cue and close cue)

    /// Types `text` in a start-cue field and commits it, as the operator does.
    private func type(_ text: String, in field: SettingsField, _ sc: WorkspaceSettingsWindowController) {
        field.stringValue = text
        field.markTyped()
        commit(sc, field)
    }

    /// Checklist: Settings, General → two rows, each a tick with a cue-number field; both start unticked
    /// and empty, the field disabled until ticked; a tick with an empty field is refused with a line and
    /// stores nothing.
    func testTheStartCueRowsStartUntickedAndEmptyAndATickNeedsANumber() async throws {
        let (rig, sc) = try await open()
        for (check, field) in [(sc.openCueCheck, sc.openCueField), (sc.closeCueCheck, sc.closeCueField)] {
            XCTAssertEqual(check.state, .off)
            XCTAssertEqual(field.stringValue, "")
            XCTAssertFalse(field.isEnabled, "the field waits for the tick")
        }
        sc.openCueCheck.performClick(nil)
        XCTAssertEqual(sc.openCueCheck.state, .on)
        XCTAssertTrue(sc.openCueField.isEnabled, "ticking opens the field")
        XCTAssertTrue(sc.window?.firstResponder === sc.openCueField.currentEditor(), "and puts the caret in it")
        // Nothing typed and the caret leaves (Return): nothing is stored, the box is drawn empty again and
        // the line says a number is needed. A tick left empty is not a setting.
        sc.window?.makeFirstResponder(nil)
        await assertEventually("the tick is refused with a line") {
            sc.model.message == loc("settings.general.startCue.empty") && sc.openCueCheck.state == .off
        }
        XCTAssertEqual(sc.messageLabel.stringValue, loc("settings.general.startCue.empty"))
        XCTAssertFalse(sc.openCueField.isEnabled)
        XCTAssertEqual(rig.store.startCue(.open), .off)
        // Typed and emptied again: refused the same way.
        sc.openCueCheck.performClick(nil)
        sc.openCueField.markTyped()
        sc.window?.makeFirstResponder(nil)
        await assertEventually("the refusal is said") {
            sc.model.message == loc("settings.general.startCue.empty")
        }
        XCTAssertEqual(rig.store.startCue(.open), .off)
        await assertEventually("the box is empty again") { sc.openCueCheck.state == .off }
        let sent = rig.wire.commands.filter { "\($0)".contains("open_cue") }
        XCTAssertTrue(sent.isEmpty, "nothing reached the engine")
    }

    /// Unticking a row keeps its number in the field (greyed), as QLab keeps it beside an empty box; the
    /// cue no longer runs or is offered. Ticking it again brings the same cue back without typing.
    func testUntickingKeepsTheNumberAndTickingAgainBringsTheCueBack() async throws {
        let (rig, sc) = try await open()
        sc.openCueCheck.performClick(nil)
        type("1", in: sc.openCueField, sc)
        await assertEventually("stored") { rig.store.startCue(.open) == .cue(id: self.intro, number: "1") }
        sc.openCueCheck.performClick(nil)
        await assertEventually("unticked") { rig.store.startCue(.open) == .off }
        await assertEventually("the box is empty") { sc.openCueCheck.state == .off }
        XCTAssertEqual(sc.openCueField.stringValue, "1", "the number stays")
        XCTAssertFalse(sc.openCueField.isEnabled)
        XCTAssertEqual(rig.store.model?.settings["open_cue"], .string(intro.raw))
        XCTAssertEqual(rig.store.model?.settings["open_cue_on"], .bool(false))
        sc.openCueCheck.performClick(nil)
        await assertEventually("ticked again, the same cue") {
            rig.store.startCue(.open) == .cue(id: self.intro, number: "1") && sc.openCueCheck.state == .on
                && sc.openCueField.isEnabled
        }
        XCTAssertEqual(sc.openCueField.stringValue, "1")
        // One Undo takes the tick off again, the number still there.
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually { rig.store.startCue(.open) == .off && sc.openCueCheck.state == .off }
        XCTAssertEqual(sc.openCueField.stringValue, "1")
    }

    /// A settings field being typed in is edited without spelling, grammar, substitution or data checks
    /// (a field of numbers gains nothing from them), and the app's other text keeps its own editor.
    func testASettingsFieldIsEditedWithNoSpellingSubstitutionOrDataChecks() async throws {
        let other = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100), styleMask: [.titled],
            backing: .buffered, defer: false)
        other.isReleasedWhenClosed = false
        let stock = try XCTUnwrap(other.fieldEditor(true, for: nil) as? NSTextView)
        let stockSpelling = stock.isContinuousSpellCheckingEnabled
        let (_, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        XCTAssertTrue(window.makeFirstResponder(sc.panicField))
        let editor = try XCTUnwrap(sc.panicField.currentEditor() as? NSTextView, "the field is being typed in")
        XCTAssertTrue(editor === sc.plainEditor)
        XCTAssertTrue(editor.isFieldEditor)
        XCTAssertFalse(editor.isContinuousSpellCheckingEnabled)
        XCTAssertFalse(editor.isGrammarCheckingEnabled)
        XCTAssertFalse(editor.isAutomaticSpellingCorrectionEnabled)
        XCTAssertFalse(editor.isAutomaticQuoteSubstitutionEnabled)
        XCTAssertFalse(editor.isAutomaticDashSubstitutionEnabled)
        XCTAssertFalse(editor.isAutomaticTextReplacementEnabled)
        XCTAssertFalse(editor.isAutomaticLinkDetectionEnabled)
        XCTAssertFalse(editor.isAutomaticDataDetectionEnabled)
        // Leaving the field ends the typing at once.
        XCTAssertTrue(window.makeFirstResponder(nil))
        XCTAssertNil(sc.panicField.currentEditor())
        XCTAssertEqual(stock.isContinuousSpellCheckingEnabled, stockSpelling, "another window's editor is untouched")
        XCTAssertFalse(stock === sc.plainEditor)
        other.close()
    }

    /// A cue number longer than the field shows is in the field's tooltip.
    func testALongCueNumberIsInTheFieldsTooltip() async throws {
        let (rig, sc) = try await open()
        sc.closeCueCheck.performClick(nil)
        type("1", in: sc.closeCueField, sc)
        await assertEventually { rig.store.startCue(.close) != .off }
        let long = "1.0.2.33-overture-reprise"
        guard case .success = await rig.store.setNumber(intro, long) else { return XCTFail("number") }
        await assertEventually("the field follows") { sc.closeCueField.stringValue == long }
        XCTAssertEqual(sc.closeCueField.toolTip, long)
        XCTAssertGreaterThan(
            sc.closeCueField.attributedStringValue.size().width, sc.closeCueField.bounds.width,
            "the number is wider than the field, so the tooltip is what shows it whole")
    }

    /// Every control of the General category's pages is on screen at the window's least and default sizes, clear of the
    /// refusal line under the page (a long refusal included), so the page needs no scrolling; also with both
    /// start-cue rows naming a cue deleted since, each with its red line.
    func testEveryGeneralControlFitsAtTheLeastAndDefaultSizeClearOfTheRefusalLine() async throws {
        let (rig, sc) = try await open()
        sc.openCueCheck.performClick(nil)
        type("1", in: sc.openCueField, sc)
        sc.closeCueCheck.performClick(nil)
        type("2", in: sc.closeCueField, sc)
        await assertEventually { rig.store.startCue(.open) != .off && rig.store.startCue(.close) != .off }
        for cue in [intro, group] {
            guard case .success = await rig.store.send(command: .removeCue(cue)) else { return XCTFail("delete") }
        }
        await assertEventually("both rows are flagged") { !sc.openCueLine.isHidden && !sc.closeCueLine.isHidden }
        let window = try XCTUnwrap(sc.window)
        // The least window, title bar included, fits a 1024 x 768 screen under its menu bar (744 pt).
        let least = window.frameRect(forContentRect: NSRect(origin: .zero, size: window.contentMinSize))
        XCTAssertLessThanOrEqual(least.height, 744, "the least settings window fits a 768-high screen")
        let content = try XCTUnwrap(window.contentView)
        let page = try XCTUnwrap(sc.openCueCheck.superview, "the General page's grid")
        func controls(_ view: NSView) -> [NSView] {
            view is NSControl ? [view] : view.subviews.flatMap(controls)
        }
        sc.model.message = String(repeating: "A refusal that runs on and on. ", count: 12)
        sc.redraw()
        for size in [NSSize(width: 900, height: window.contentMinSize.height), window.contentMinSize] {
            window.setContentSize(size)
            content.layoutSubtreeIfNeeded()
            let line = content.convert(sc.messageLabel.bounds, from: sc.messageLabel)
            for (tab, least) in [(SettingsPage.files, 10), (.display, 8), (.general, 14)] {
                sc.show(page: tab)
                content.layoutSubtreeIfNeeded()
                var seen = 0
                let shown = try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
                for view in controls(shown) where !view.isHiddenOrHasHiddenAncestor && view.frame.height > 0 {
                    let r = content.convert(view.bounds, from: view)
                    XCTAssertTrue(content.bounds.contains(r), "\(view) on \(tab) at \(size): \(r) in \(content.bounds)")
                    XCTAssertFalse(
                        r.intersects(line), "\(view) on \(tab) at \(size) runs into the refusal line \(line)")
                    seen += 1
                }
                XCTAssertGreaterThanOrEqual(seen, least, "the \(tab) page's controls were looked at")
            }
            // Each box's words are on the line of its field's text, which is drawn at the field's middle.
            let labels = page.subviews.compactMap { $0 as? NSTextField }.filter { !$0.isEditable }
            for field in [sc.goIntervalField, sc.panicField] {
                let label = try XCTUnwrap(
                    labels.first {
                        $0.frame.maxX < field.frame.minX && $0.frame.intersects(field.frame.insetBy(dx: -900, dy: 0))
                    })
                XCTAssertEqual(label.frame.midY, field.frame.midY, accuracy: 1, "\(label.stringValue)")
            }
            for (box, field) in [
                (sc.openCueCheck, sc.openCueField), (sc.closeCueCheck, sc.closeCueField),
                (sc.autoNumberCheck, sc.autoNumberField),
            ] {
                XCTAssertEqual(box.frame.midY, field.frame.midY, accuracy: 1.5, box.title)
            }
        }
    }

    /// Checklist: a number no cue has is refused with a line saying so and the field goes back; a number a
    /// cue has is stored (by the cue, not by the text).
    func testTypingANumberNoCueHasIsRefusedAndTheFieldGoesBack() async throws {
        let (rig, sc) = try await open()
        sc.openCueCheck.performClick(nil)
        type("77", in: sc.openCueField, sc)
        await assertEventually("the refusal names the number") {
            sc.model.message == String(format: loc("settings.general.startCue.noCue"), "77")
        }
        await assertEventually("the field goes back") { sc.openCueField.stringValue == "" }
        XCTAssertEqual(rig.store.startCue(.open), .off)
        type("1", in: sc.openCueField, sc)
        await assertEventually("the cue is stored") { rig.store.startCue(.open) == .cue(id: self.intro, number: "1") }
        XCTAssertEqual(sc.openCueField.stringValue, "1")
        XCTAssertEqual(rig.store.model?.settings["open_cue"], .string(intro.raw))
        await assertEventually("the refusal's line is gone") { sc.model.message == nil }
    }

    /// Checklist: the change is one Undo step and marks the workspace unsaved; the Close row is independent.
    func testTheStartCueIsOneUndoStepAndMarksTheWorkspaceUnsaved() async throws {
        let (rig, sc) = try await open()
        XCTAssertEqual(rig.store.document?.dirty, false)
        sc.closeCueCheck.performClick(nil)
        type("2", in: sc.closeCueField, sc)
        await assertEventually("stored") { rig.store.startCue(.close) != .off }
        await assertEventually("unsaved") { rig.store.document?.dirty == true }
        XCTAssertEqual(rig.store.startCue(.open), .off, "the other row is untouched")
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        sc.window?.makeFirstResponder(nil)  // the caret leaves, as the operator's Return or click does
        await assertEventually("one Undo takes it off") { rig.store.startCue(.close) == .off }
        await assertEventually("the row shows it") {
            sc.closeCueCheck.state == .off && sc.closeCueField.stringValue == "" && !sc.closeCueField.isEnabled
        }
        guard case .success = await rig.store.redo() else { return XCTFail("redo") }
        await assertEventually("Redo puts it back") { sc.closeCueField.stringValue == "2" }
    }

    /// Checklist: renumbering the cue keeps the setting pointing at it; deleting it turns the field red
    /// with a line; Undo of the delete restores both.
    func testRenumberingTheStartCueKeepsTheLinkAndDeletingItFlagsTheRowUntilUndo() async throws {
        let (rig, sc) = try await open()
        sc.openCueCheck.performClick(nil)
        type("1", in: sc.openCueField, sc)
        await assertEventually { rig.store.startCue(.open) != .off }
        guard case .success = await rig.store.setNumber(intro, "40") else { return XCTFail("number") }
        await assertEventually("the field follows the new number") { sc.openCueField.stringValue == "40" }
        XCTAssertEqual(rig.store.startCue(.open), .cue(id: intro, number: "40"), "the same cue")
        guard case .success = await rig.store.send(command: .removeCue(intro)) else { return XCTFail("delete") }
        await assertEventually("the row is flagged") { !sc.openCueLine.isHidden }
        XCTAssertEqual(sc.openCueLine.stringValue, loc("settings.general.startCue.gone"))
        XCTAssertEqual(sc.openCueField.textColor, .systemRed)
        XCTAssertEqual(sc.openCueCheck.state, .on, "the tick stays")
        XCTAssertEqual(rig.store.startCue(.open), .missing)
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually("the cue and the row are back") {
            sc.openCueLine.isHidden && sc.openCueField.stringValue == "40"
        }
        XCTAssertEqual(rig.store.startCue(.open), .cue(id: intro, number: "40"))
    }

    /// Checklist: the rows keep tick, label and number field on screen, apart, at the window's least size.
    func testTheStartCueRowsStayOnScreenAndApartInANarrowWindow() async throws {
        let (_, sc) = try await open()
        let window = try XCTUnwrap(sc.window)
        window.setContentSize(window.contentMinSize)
        window.contentView?.layoutSubtreeIfNeeded()
        let content = try XCTUnwrap(window.contentView)
        for (check, field) in [(sc.openCueCheck, sc.openCueField), (sc.closeCueCheck, sc.closeCueField)] {
            let c = content.convert(check.bounds, from: check)
            let f = content.convert(field.bounds, from: field)
            XCTAssertTrue(content.bounds.contains(c), "the tick and label fit: \(c) in \(content.bounds)")
            XCTAssertTrue(content.bounds.contains(f), "the field fits: \(f) in \(content.bounds)")
            XCTAssertFalse(c.intersects(f), "the label does not run into the field")
            XCTAssertGreaterThan(f.width, 40)
        }
    }

    /// Checklist: saved and reopened, both ticks and numbers come back as set; a workspace saved without
    /// them loads with both off.
    func testTheStartCuesAreSavedWithTheWorkspaceAndComeBackAsSet() async throws {
        let (rig, sc) = try await open()
        sc.openCueCheck.performClick(nil)
        type("1", in: sc.openCueField, sc)
        sc.closeCueCheck.performClick(nil)
        type("2", in: sc.closeCueField, sc)
        await assertEventually { rig.store.startCue(.open) != .off && rig.store.startCue(.close) != .off }
        guard case .success = await rig.store.save() else { return XCTFail("save") }
        // The saved file, as another workspace (the engine holds one open workspace per file and id).
        let saved = try XCTUnwrap(rig.store.document?.path)
        var file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: saved, encoding: .utf8)))
        XCTAssertEqual(file["workspace"]?["settings"]?["open_cue"], .string(intro.raw), "the file holds the cue")
        XCTAssertEqual(file["workspace"]?["settings"]?["open_cue_on"], .bool(true), "and the tick")
        file["workspace"]?.set("id", .string(UUID().uuidString.lowercased()))
        let copy = URL(fileURLWithPath: saved).deletingLastPathComponent().appendingPathComponent("Reopened.openlab")
        try file.text().write(to: copy, atomically: true, encoding: .utf8)
        let doc = try await engine.open(path: copy.path)
        let reopened = Rig(engine: engine, workspace: doc)
        let connected = await reopened.connect()
        XCTAssertTrue(connected)
        await assertEventually { reopened.store.model != nil }
        XCTAssertEqual(reopened.store.startCue(.open), .cue(id: intro, number: "1"))
        XCTAssertEqual(reopened.store.startCue(.close), .cue(id: group, number: "2"))
        let fresh = try await Rig.open("Demo", on: engine)
        await assertEventually { fresh.store.model != nil }
        XCTAssertEqual(fresh.store.startCue(.open), .off, "a workspace saved without them has both off")
        XCTAssertEqual(fresh.store.startCue(.close), .off)
    }

    private var group: ModelID { H.group }
}
