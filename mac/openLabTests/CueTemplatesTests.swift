// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// CUE-10: the Cue Templates page and the cues made from a template, on the real engine. Each test is
/// one acceptance flow of the issue: the user edits a template on the page (the inspector of the type),
/// then makes cues as the toolbar, menu and Finder drops do, and what is in the workspace is asserted.
@MainActor
final class CueTemplatesTests: XCTestCase {
    typealias H = CueListHarness

    private func open() async throws -> (H, CueEditor, CueTemplatesPane) {
        let (h, editor, _) = try await CueEditingTests.harness()
        let pane = CueTemplatesPane(store: h.store)
        return (h, editor, pane)
    }

    /// Types `text` into the template inspector's field and commits it, as the user does.
    private func type(_ pane: CueTemplatesPane, _ field: InspectorField, _ text: String) {
        pane.inspector.field(field)?.stringValue = text
        pane.inspector.commit(field)
    }

    private func storedDuration(_ h: H, _ type: String) -> Double? {
        CueTemplates.stored(type, in: h.store.model!)?["kind"]?["duration"]?.doubleValue
    }

    private func duration(_ h: H, _ id: ModelID) -> Double? {
        h.store.model?.cue(id)?.raw["kind"]?["duration"]?.doubleValue
    }

    private func stored(_ h: H, _ type: String, _ key: String) -> JSONValue? {
        CueTemplates.stored(type, in: h.store.model!)?[key]
    }

    /// Sets the template of `type` to the one the inspector shows, changed by `edit`, as one command.
    private func setTemplate(_ h: H, _ type: String, _ edit: (inout JSONValue) -> Void) async throws {
        var template = try XCTUnwrap(CueTemplates.shownJSON(type, in: h.store.model!))
        edit(&template)
        guard case .success = await h.store.send(command: CueTemplates.setCommand(type, template)) else {
            return XCTFail("set the \(type) template")
        }
    }

    private func setKind(_ template: inout JSONValue, _ key: String, _ value: JSONValue) {
        var kind = template["kind"] ?? .object([:])
        kind.set(key, value)
        template.set("kind", kind)
    }

    private func got<T>(_ value: T?, line: UInt = #line) throws -> T { try XCTUnwrap(value, line: line) }

    /// A stored number, whether the engine wrote it as a whole number or not.
    private func num(_ value: JSONValue?) -> Double? { value?.doubleValue }

    private func raw(_ h: H, _ id: ModelID, _ key: String) -> JSONValue? { h.store.model?.cue(id)?.raw[key] }

    private func order(_ h: H) -> [ModelID] { h.vc.roots.map(\.id) }

    private func wav(named name: String) throws -> URL { try tempFiles([name])[0] }

    // MARK: The page

    /// Workspace open → Workspace Settings > Templates > Cue Templates → a list of every cue type the app
    /// has, with the inspector below it; picking a type shows that type's template.
    func testThePageListsEveryCueTypeAndPickingOneShowsItsTemplate() async throws {
        let (_, _, pane) = try await open()
        XCTAssertEqual(
            Set(pane.kinds.map(\.wireType)), Set(NewCueKind.allCases.map(\.wireType)), "every cue type the app makes")
        XCTAssertEqual(pane.table.numberOfRows, NewCueKind.allCases.count)
        XCTAssertEqual(pane.kinds.count, NewCueKind.allCases.count, "none twice")
        for kind in [NewCueKind.fade, .audio, .network] {
            pane.select(kind)
            XCTAssertEqual(pane.inspector.cue?.kindType, kind.wireType, "the inspector shows the \(kind) template")
            XCTAssertEqual(pane.table.selectedRow, pane.kinds.firstIndex(of: kind), "its row is the picked one")
        }
        // A click on a row picks it, as the table does.
        let row = try XCTUnwrap(pane.kinds.firstIndex(of: .text))
        pane.table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        XCTAssertEqual(pane.pickedKind, .text)
        XCTAssertEqual(pane.inspector.cue?.kindType, "text")
    }

    /// The settings window lists the page under its own category (Templates) and opens on it.
    func testTheSettingsWindowOpensOnTheCueTemplatesPage() async throws {
        let rig = try await Rig.open("Demo")
        let wc = WorkspaceWindowController(store: rig.store)
        addTeardownBlock { @MainActor in wc.window?.close() }
        await wc.showSettings(page: .cueTemplates).value
        XCTAssertEqual(wc.settingsWindow.shownPage, .cueTemplates)
        XCTAssertEqual(
            wc.settingsWindow.categoryTable.selectedRow, SettingsCategory.allCases.firstIndex(of: .templates))
        wc.settingsWindow.close()
    }

    // MARK: Editing

    /// The Audio template open → the operator edits it in the inspector (name, notes, pre-wait, continue
    /// mode) → every edit is shown at once; the workspace shows as edited; Undo steps the edit back.
    func testEditingTheAudioTemplateShowsEachEditAtOnceMarksTheWorkspaceEditedAndUndoSteps() async throws {
        let (h, editor, pane) = try await open()
        pane.select(.audio)
        type(pane, .name, "Spot")
        await assertEventually("name stored") { self.stored(h, "audio", "name") == .string("Spot") }
        type(pane, .preWait, "1.5")
        await assertEventually("pre-wait stored") { self.num(self.stored(h, "audio", "pre_wait")) == 1.5 }
        pane.inspector.notesView.string = "Door bell"
        _ = pane.inspector.commit(.notes)
        await assertEventually("notes stored") { self.stored(h, "audio", "notes") == .string("Door bell") }
        let popup = pane.inspector.continuePopup
        popup.selectItem(at: 1)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
        await assertEventually("continue mode stored") {
            self.stored(h, "audio", "continue_mode") == .string(InspectorViewController.continueModes[1])
        }
        // Each edit is on the page at once, as it is in a cue's inspector.
        XCTAssertEqual(pane.inspector.field(.name)?.stringValue, "Spot")
        XCTAssertEqual(pane.inspector.notesView.string, "Door bell")
        XCTAssertEqual(popup.indexOfSelectedItem, 1)
        XCTAssertEqual(h.store.document?.dirty, true, "the workspace shows as edited")
        await editor.undo()
        await assertEventually("the last edit is stepped back") {
            self.stored(h, "audio", "continue_mode") == .string(InspectorViewController.continueModes[0])
        }
        XCTAssertEqual(stored(h, "audio", "name"), .string("Spot"), "the earlier edits stay")
        await assertEventually("the page shows it") { pane.inspector.continuePopup.indexOfSelectedItem == 0 }
    }

    /// An effect is added to a type's template and its name typed before the engine has the template: the second
    /// edit does not store the template anew over the first.
    func testAnEffectAndANameGivenToANewTemplateAtOnceAreBothKept() async throws {
        let (h, _, pane) = try await open()
        pane.select(.audio)
        XCTAssertNil(CueTemplates.stored("audio", in: try XCTUnwrap(h.store.model)))
        let holder = EffectHolder.cue(CueTemplates.id(for: "audio"))
        XCTAssertNotNil(pane.inspector.effectEdits.add("reverb", to: holder))
        type(pane, .name, "Spot")
        await assertEventually("name stored") { self.stored(h, "audio", "name") == .string("Spot") }
        _ = await pane.inspector.effectEdits.settle()
        XCTAssertEqual(pane.inspector.effectEdits.effects(of: holder).map(\.kind), ["reverb"])
        let kept = CueTemplates.shown("audio", in: try XCTUnwrap(h.store.model))
        XCTAssertEqual(CueEffect.list(of: kept).map(\.kind), ["reverb"], "the engine has it")
    }

    /// A template edit is one undo step; undo puts the type back to the built-in default.
    func testUndoOfATemplateEditRestoresTheBuiltInDefault() async throws {
        let (h, editor, pane) = try await open()
        pane.select(.wait)
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "wait") == 8 }
        await editor.undo()
        await assertEventually("gone") { CueTemplates.stored("wait", in: h.store.model!) == nil }
        h.vc.select([H.intro])
        let added = await editor.add(.wait)
        XCTAssertNotEqual(duration(h, try XCTUnwrap(added)), 8)
    }

    /// Every type's template on the page → the operator types a name and a pre-wait into its inspector → each
    /// type keeps both edits and no refusal is shown (a Group's template used to be refused whole).
    func testEveryTypesTemplateKeepsANameAndAPreWaitTypedIntoIt() async throws {
        let (h, _, pane) = try await open()
        for kind in CueTemplates.order {
            pane.select(kind)
            XCTAssertEqual(pane.inspector.cue?.kindType, kind.wireType, "the \(kind) template is shown")
            type(pane, .name, "T \(kind.rawValue)")
            await assertEventually("\(kind) name stored") {
                self.stored(h, kind.wireType, "name") == .string("T \(kind.rawValue)")
            }
            type(pane, .preWait, "2")
            await assertEventually("\(kind) pre-wait stored") {
                self.num(self.stored(h, kind.wireType, "pre_wait")) == 2
            }
            XCTAssertEqual(pane.inspector.messageLabel.stringValue, "", "no refusal for the \(kind) template")
            XCTAssertEqual(pane.inspector.field(.name)?.stringValue, "T \(kind.rawValue)", "the \(kind) edit is shown")
        }
    }

    /// The Group template named and given a pre-wait, the second typed before the first is answered → a new
    /// Group cue starts with both.
    func testANewGroupCueStartsAsTheGroupTemplate() async throws {
        let (h, editor, pane) = try await open()
        pane.select(.group)
        type(pane, .name, "Scene")
        type(pane, .preWait, "1.5")
        await assertEventually("stored") { self.num(self.stored(h, "group", "pre_wait")) == 1.5 }
        XCTAssertEqual(stored(h, "group", "name"), .string("Scene"))
        h.vc.select([H.intro])
        let group = try got(await editor.add(.group))
        XCTAssertEqual(raw(h, group, "name"), .string("Scene"))
        XCTAssertEqual(num(raw(h, group, "pre_wait")), 1.5)
    }

    /// The Group template made a playlist that crossfades, on its Playlist tab → a new Group cue is one.
    func testANewGroupCueTakesTheTemplatesCrossfade() async throws {
        let (h, editor, pane) = try await open()
        pane.select(.group)
        let inspector = pane.inspector
        inspector.groupModeRadios[1].performClick(nil)
        await assertEventually("the tab came") {
            inspector.tabView.tabViewItems.contains { $0.identifier as? String == "playlist" }
        }
        inspector.playlist.onCheck.performClick(nil)
        inspector.playlist.outPopup.selectItem(withTitle: loc("fade.shape.linear"))
        _ = inspector.playlist.outPopup.target?.perform(
            inspector.playlist.outPopup.action, with: inspector.playlist.outPopup)
        func held(_ kind: JSONValue?) -> PlaylistCrossfade { PlaylistCrossfade(json: kind?["crossfade"]) }
        await assertEventually("stored") { held(self.stored(h, "group", "kind")).fadeOut.shape.type == "linear" }
        XCTAssertTrue(held(stored(h, "group", "kind")).on, "the edit before it is kept")
        h.vc.select([H.intro])
        let group = try got(await editor.add(.group))
        XCTAssertEqual(raw(h, group, "kind")?["mode"]?["type"], .string("playlist"))
        XCTAssertEqual(held(raw(h, group, "kind")), held(stored(h, "group", "kind")))
    }

    /// Any type's template shown, edited and shown again → its Number field is off and reads not applicable
    /// (a template has no number), and the inspector there has no pop-out button.
    func testATemplatesNumberReadsNotApplicableAndItsInspectorDoesNotPopOut() async throws {
        let (h, _, pane) = try await open()
        func check(_ why: String) {
            let number = pane.inspector.numberField
            XCTAssertFalse(number.isEnabled, "\(why): off")
            XCTAssertEqual(number.stringValue, "", why)
            XCTAssertEqual(number.placeholderString, loc("inspector.template.notApplicable"), "\(why): not applicable")
            pane.view.layoutSubtreeIfNeeded()
            let words = NSAttributedString(
                string: number.placeholderString ?? "", attributes: [.font: number.font ?? .systemFont(ofSize: 13)])
            let room = number.cell?.drawingRect(forBounds: number.bounds).width ?? 0
            XCTAssertLessThanOrEqual(words.size().width, room, "\(why): the words fit the field whole")
            XCTAssertTrue(pane.inspector.popButton.isHidden, "\(why): no pop-out")
        }
        pane.select(.group)
        check("group shown")
        type(pane, .name, "Scene")
        await assertEventually("stored") { self.stored(h, "group", "name") == .string("Scene") }
        pane.inspector.render(force: Set(InspectorField.allCases))
        check("after an edit")
        pane.select(.audio)
        check("audio shown")
    }

    /// An edit the engine cannot read (here a Group kind sent without its children) is never worded to the
    /// operator in the engine's parser terms: the line says the change was not made, in plain words.
    func testAnEditTheEngineCannotReadIsToldInPlainWords() async throws {
        let (h, _, _) = try await open()
        var group = try XCTUnwrap(CueTemplates.shownJSON("group", in: h.store.model!))
        guard case .object(var kind)? = group["kind"] else { return XCTFail("a Group template has a kind") }
        kind["children"] = nil
        group.set("kind", .object(kind))
        guard case .failure(let error) = await h.store.send(command: CueTemplates.setCommand("group", group)) else {
            return XCTFail("the engine took a Group kind with no children")
        }
        let line = String(format: loc("inspector.refused"), FailureText.editReason(error))
        for word in ["protocol", "JSON", "children", "`"] {
            XCTAssertFalse(line.contains(word), "no wire wording (\(word)) in: \(line)")
        }
        XCTAssertEqual(FailureText.editReason(error), loc("error.common.other"))
        // A refused edit keeps the engine's reason, which names what is wrong with it.
        let refused = EngineError.engine(code: .commandRefused, message: "pre-wait must be 0 or more")
        XCTAssertEqual(FailureText.editReason(refused), "pre-wait must be 0 or more")
    }

    // MARK: New cues

    /// An Audio template set → a new Audio cue from the toolbar and from the menu starts with the
    /// template's values, in the same place and selection as before; the cue is numbered as ever.
    func testANewAudioCueFromTheToolbarAndTheMenuStartsAsTheTemplate() async throws {
        let (h, editor, _) = try await open()
        try await setTemplate(h, "audio") { template in
            template.set("name", .string("Spot"))
            template.set("notes", .string("Door bell"))
            template.set("pre_wait", .double(1.5))
            template.set("continue_mode", .string("auto_continue"))
            self.setKind(
                &template, "levels",
                {
                    var levels = template["kind"]?["levels"] ?? .object([:])
                    levels.set("master_db", .double(-6))
                    return levels
                }())
        }
        // The menu: after the selected cue.
        h.vc.select([H.intro])
        let before = order(h)
        let fromMenu = try got(await editor.add(.audio))
        let introAt = try XCTUnwrap(before.firstIndex(of: H.intro))
        XCTAssertEqual(order(h)[introAt + 1], fromMenu, "after the selected cue, as before")
        XCTAssertEqual(h.vc.selectedIDs(), [fromMenu], "and selected")
        // The toolbar and the list's own menu: at a given place.
        let fromToolbar = try got(await editor.add(.audio, after: [H.intro], at: (nil, 0)))
        XCTAssertEqual(order(h).first, fromToolbar, "at the place given")
        for id in [fromMenu, fromToolbar] {
            XCTAssertEqual(raw(h, id, "name"), .string("Spot"))
            XCTAssertEqual(raw(h, id, "notes"), .string("Door bell"))
            XCTAssertEqual(num(raw(h, id, "pre_wait")), 1.5)
            XCTAssertEqual(raw(h, id, "continue_mode"), .string("auto_continue"))
            XCTAssertEqual(num(h.store.model?.cue(id)?.raw["kind"]?["levels"]?["master_db"]), -6)
            XCTAssertNotEqual(raw(h, id, "number"), .string(""), "numbered as ever")
        }
        XCTAssertNotEqual(raw(h, fromMenu, "number"), raw(h, fromToolbar, "number"), "each its own number")
        XCTAssertNotEqual(raw(h, fromMenu, "id"), .string(CueTemplates.id(for: "audio").raw), "a cue of its own id")
    }

    /// An Audio template set → a file dragged into the cue list → the new cue has the template's values and
    /// the file as its target; a name set in the template is kept, an empty name falls back to the file's.
    func testADroppedFileTakesTheTemplateAndKeepsItsNameOrTheFilesOwn() async throws {
        let (h, editor, _) = try await open()
        try await setTemplate(h, "audio") { template in
            template.set("name", .string("Spot"))
            template.set("pre_wait", .double(2))
        }
        let file = try wav(named: "Door.wav")
        let named = try got(await editor.addFiles([file], parent: nil, index: 0).first)
        XCTAssertEqual(h.store.model?.cue(named)?.name, "Spot", "the template's name is kept")
        XCTAssertEqual(h.store.model?.cue(named)?.displayName, "Spot")
        XCTAssertEqual(num(raw(h, named, "pre_wait")), 2)
        XCTAssertEqual(
            h.store.model?.cue(named)?.raw["kind"]?["media"], .string(CueEditor.mediaPath(file)),
            "the file is its target")
        try await setTemplate(h, "audio") { $0.set("name", .string("")) }
        let unnamed = try got(await editor.addFiles([file], parent: nil, index: 0).first)
        XCTAssertEqual(h.store.model?.cue(unnamed)?.displayName, "Door.wav", "an empty name falls back to the file's")
        XCTAssertEqual(num(raw(h, unnamed, "pre_wait")), 2, "the rest is the template's")
    }

    /// The Fade template's duration set to 8 s → a new Fade cue shows 8 s.
    func testANewFadeCueTakesTheFadeTemplatesDuration() async throws {
        let (h, editor, pane) = try await open()
        pane.select(.fade)
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "fade") == 8 }
        h.vc.select([H.intro])
        let fade = try got(await editor.add(.fade))
        XCTAssertEqual(duration(h, fade), 8)
    }

    /// A template with a target (a cue it points at, or a file) → a new cue of that type has that target;
    /// the other types are unchanged.
    func testATemplatesTargetIsTheNewCuesTargetAndOtherTypesAreUnchanged() async throws {
        let (h, editor, _) = try await open()
        try await setTemplate(h, "fade") { self.setKind(&$0, "target", .string(H.intro.raw)) }
        h.vc.select([])
        let fade = try got(await editor.add(.fade))
        XCTAssertEqual(h.store.model?.cue(fade)?.raw["kind"]?["target"], .string(H.intro.raw), "the cue it points at")
        let file = try wav(named: "Template.wav")
        try await setTemplate(h, "audio") { self.setKind(&$0, "media", .string(CueEditor.mediaPath(file))) }
        h.vc.select([])
        let audio = try got(await editor.add(.audio))
        XCTAssertEqual(
            h.store.model?.cue(audio)?.raw["kind"]?["media"], .string(CueEditor.mediaPath(file)), "the file it names")
        h.vc.select([])
        let wait = try got(await editor.add(.wait))
        let builtIn = try XCTUnwrap(
            NewCueKind.wait.cueJSON(id: "x", patch: h.store.model?.patches.first))
        XCTAssertEqual(
            num(h.store.model?.cue(wait)?.raw["kind"]?["duration"]), num(builtIn["kind"]?["duration"]),
            "a type with no template is as ever")
        let memo = try got(await editor.add(.memo))
        XCTAssertNil(h.store.model?.cue(memo)?.raw["kind"]?["target"])
    }

    /// A template set → the operator pastes an existing cue → the copy keeps the original's values, not
    /// the template's. (The app has no separate Duplicate command: Copy and Paste make the copy.)
    func testAPastedCueKeepsTheOriginalsValuesNotTheTemplates() async throws {
        let (h, editor, _) = try await open()
        editor.pasteboard = NSPasteboard.withUniqueName()
        let original = try XCTUnwrap(h.store.model?.cue(H.intro))
        try await setTemplate(h, "audio") { template in
            template.set("name", .string("Spot"))
            template.set("pre_wait", .double(7))
        }
        h.vc.select([H.intro])
        let copied = await editor.copySelection(of: [H.intro])
        XCTAssertTrue(copied)
        let count = order(h).count
        await editor.paste(after: [H.intro])
        await assertEventually("pasted") { self.order(h).count == count + 1 }
        let pasted = try XCTUnwrap(h.vc.selectedIDs().first)
        XCTAssertNotEqual(pasted, H.intro)
        XCTAssertEqual(h.store.model?.cue(pasted)?.name, original.name, "the original's name")
        XCTAssertEqual(raw(h, pasted, "pre_wait"), original.raw["pre_wait"], "the original's pre-wait")
        XCTAssertNotEqual(raw(h, pasted, "pre_wait"), .double(7))
    }

    /// A template set → existing cues of that type are unchanged; only cues made afterwards use it.
    func testExistingCuesAreUnchangedByATemplateOnlyLaterCuesUseIt() async throws {
        let (h, editor, pane) = try await open()
        h.vc.select([H.intro])
        let old = try got(await editor.add(.wait))
        let cuesBefore = h.store.model?.cue(old)?.raw
        let introBefore = h.store.model?.cue(H.intro)?.raw
        pane.select(.wait)
        type(pane, .duration, "8")
        await assertEventually("wait stored") { self.storedDuration(h, "wait") == 8 }
        pane.select(.audio)
        type(pane, .name, "Spot")
        await assertEventually("audio stored") { self.stored(h, "audio", "name") == .string("Spot") }
        XCTAssertEqual(h.store.model?.cue(old)?.raw, cuesBefore, "the Wait cue made before is as it was")
        XCTAssertEqual(h.store.model?.cue(H.intro)?.raw, introBefore, "the Audio cue made before is as it was")
        let later = try got(await editor.add(.wait))
        XCTAssertEqual(duration(h, later), 8, "a later cue uses the template")
    }

    // MARK: Refusals, levels, saving

    /// A template whose value a real cue refuses (a negative time, a time past the limit, a level above the
    /// maximum) is refused as it is there, with the range stated; the template keeps its previous value.
    func testATemplateRefusesWhatACueRefusesAndKeepsItsPreviousValue() async throws {
        let (h, _, pane) = try await open()
        pane.select(.wait)
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "wait") == 8 }
        type(pane, .duration, "-5")
        XCTAssertEqual(pane.inspector.messageLabel.stringValue, loc("inspector.invalid.time"), "the range is stated")
        XCTAssertEqual(storedDuration(h, "wait"), 8, "a negative time changed nothing")
        type(pane, .duration, "99999999")
        await assertEventually("the engine's refusal is shown") {
            pane.inspector.messageLabel.stringValue.hasPrefix(String(loc("inspector.refused").dropLast(2)))
                || !pane.inspector.messageLabel.stringValue.isEmpty
        }
        XCTAssertEqual(storedDuration(h, "wait"), 8, "the refused edit changed nothing")
        // A level above the maximum: the template's box does what a cue's does.
        func typeMaster(_ inspector: InspectorViewController, _ text: String) {
            inspector.tabView.selectTabViewItem(withIdentifier: "levels")
            let levels = inspector.audioLevels
            levels.select(.master)
            levels.beginTyping(.master)
            levels.levelField.stringValue = text
            levels.controlTextDidChange(
                Notification(name: NSControl.textDidChangeNotification, object: levels.levelField))
            levels.controlTextDidEndEditing(
                Notification(name: NSControl.textDidEndEditingNotification, object: levels.levelField))
        }
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 400), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        let cueInspector = InspectorViewController(store: h.store)
        window.contentView = cueInspector.view
        addTeardownBlock { @MainActor in window.close() }
        cueInspector.setSelection([H.intro])
        // Unsigned means below zero: a plus is what asks for a boost.
        typeMaster(cueInspector, "+99")
        await assertEventually("the cue took it") {
            self.num(h.store.model?.cue(H.intro)?.raw["kind"]?["levels"]?["master_db"]) ?? 0 > 0
        }
        let cueLevel = num(h.store.model?.cue(H.intro)?.raw["kind"]?["levels"]?["master_db"])
        pane.select(.audio)
        typeMaster(pane.inspector, "+99")
        await assertEventually("the template took it") {
            self.num(self.stored(h, "audio", "kind")?["levels"]?["master_db"]) == cueLevel
        }
        XCTAssertEqual(try XCTUnwrap(cueLevel), LevelText.maxDb, "the maximum, never above it")
    }

    /// The Audio template's levels changed → the audio inspector's Set Default Levels button gives a cue
    /// those levels, its input levels included (none listed on the template: all back to 0 dB).
    func testTheSetDefaultLevelsButtonGivesACueTheAudioTemplatesLevels() async throws {
        let (h, _, _) = try await open()
        try await setTemplate(h, "audio") { template in
            var levels = template["kind"]?["levels"] ?? .object([:])
            levels.set("master_db", .double(-6))
            levels.set("input_db", .array([.double(0), .double(-3)]))
            self.setKind(&template, "levels", levels)
        }
        let inspector = InspectorViewController(store: h.store)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 400), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = inspector.view
        addTeardownBlock { @MainActor in window.close() }
        inspector.setSelection([H.intro])
        inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        inspector.view.layoutSubtreeIfNeeded()
        var set = try XCTUnwrap(LevelSet(kind: try XCTUnwrap(h.store.model?.cue(H.intro)?.raw["kind"])))
        set.master = -10
        set.inputs = [-12]
        let levels = try XCTUnwrap(set.json(into: .object([:]))["levels"])
        guard case .success = await h.store.send(command: .setProperty(H.intro, .kindFields(["levels": levels])))
        else { return XCTFail("levels") }
        await assertEventually("the cue is at -10, its input 1 at -12") {
            let levels = h.store.model?.cue(H.intro)?.raw["kind"]?["levels"]
            return levels?["master_db"]?.doubleValue == -10
                && levels?["input_db"]?.arrayValue?.compactMap(\.doubleValue) == [-12]
        }
        inspector.audioLevels.defaultButton.performClick(nil)
        await assertEventually("the template's levels, its input levels too") {
            let levels = h.store.model?.cue(H.intro)?.raw["kind"]?["levels"]
            return levels?["master_db"]?.doubleValue == -6
                && levels?["input_db"]?.arrayValue?.compactMap(\.doubleValue) == [0, -3]
        }
        // A template that lists no input levels puts every input back to 0 dB.
        var trimmed = try XCTUnwrap(LevelSet(kind: try XCTUnwrap(h.store.model?.cue(H.intro)?.raw["kind"])))
        var plain = trimmed
        plain.inputs = []
        trimmed.inputs = [-12]
        trimmed.setDefaults(template: plain)
        XCTAssertEqual(trimmed.inputs, [])
        // Set Default Levels on a template page itself is the built-in default (a template is the thing being set).
        let shown = try XCTUnwrap(CueTemplates.stored("audio", in: h.store.model!))["kind"]
        var builtIn = try XCTUnwrap(LevelSet(kind: try XCTUnwrap(shown)))
        builtIn.setDefaults()
        XCTAssertEqual(builtIn.master, 0)
    }

    /// Templates set, workspace saved, closed, reopened (and the show file moved to another machine) → the
    /// templates are still there; another workspace has its own (new ones start with the built-in defaults).
    func testTemplatesComeBackWhenTheSavedWorkspaceIsReopenedElsewhereAndAnotherWorkspaceHasItsOwn() async throws {
        let (h, _, _) = try await open()
        try await setTemplate(h, "audio") { $0.set("name", .string("Spot")) }
        try await setTemplate(h, "wait") { self.setKind(&$0, "duration", .double(8)) }
        guard case .success = await h.store.save() else { return XCTFail("save") }
        let saved = try XCTUnwrap(h.store.document?.path)
        var file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: saved, encoding: .utf8)))
        XCTAssertEqual(file["workspace"]?["settings"]?["cue_templates"]?["audio"]?["name"], .string("Spot"))
        // Another machine: the whole show folder somewhere else, under a workspace id of its own.
        let elsewhere = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: elsewhere) }
        try FileManager.default.copyItem(at: URL(fileURLWithPath: saved).deletingLastPathComponent(), to: elsewhere)
        file["workspace"]?.set("id", .string(UUID().uuidString.lowercased()))
        let copy = elsewhere.appendingPathComponent("Moved.openlab")
        try file.text().write(to: copy, atomically: true, encoding: .utf8)
        let engine = h.rig.testEngine
        let doc = try await engine.open(path: copy.path)
        let reopened = Rig(engine: engine, workspace: doc)
        let connected = await reopened.connect()
        XCTAssertTrue(connected)
        await assertEventually { reopened.store.model != nil }
        let model = try XCTUnwrap(reopened.store.model)
        XCTAssertEqual(CueTemplates.stored("audio", in: model)?["name"], .string("Spot"))
        XCTAssertEqual(num(CueTemplates.stored("wait", in: model)?["kind"]?["duration"]), 8)
        let fresh = try await Rig.open("Demo", on: engine)
        await assertEventually { fresh.store.model != nil }
        XCTAssertNil(CueTemplates.stored("audio", in: fresh.store.model!), "another workspace has its own")
        XCTAssertEqual(
            num(CueTemplates.shown("wait", in: fresh.store.model!)?.raw["kind"]?["duration"]),
            num(NewCueKind.wait.cueJSON(id: "x", patch: nil)?["kind"]?["duration"]),
            "and starts with the built-in defaults")
    }

    /// The operator resets a template (the button on the page) → the type returns to the built-in values;
    /// Undo brings the previous template back; cues already made are unchanged.
    func testResetReturnsTheTypeToTheBuiltInValuesUndoBringsTheTemplateBackAndCuesAreUnchanged() async throws {
        let (h, editor, pane) = try await open()
        pane.select(.wait)
        XCTAssertFalse(pane.canReset, "nothing stored, nothing to reset")
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "wait") == 8 }
        h.vc.select([H.intro])
        let made = try got(await editor.add(.wait))
        let madeBefore = h.store.model?.cue(made)?.raw
        await assertEventually("reset is offered") { pane.canReset }
        pane.resetButton.performClick(nil)
        await assertEventually("dropped") { CueTemplates.stored("wait", in: h.store.model!) == nil }
        XCTAssertEqual(
            num(CueTemplates.shown("wait", in: h.store.model!)?.raw["kind"]?["duration"]),
            num(NewCueKind.wait.cueJSON(id: "x", patch: nil)?["kind"]?["duration"]), "the built-in value")
        XCTAssertEqual(h.store.model?.cue(made)?.raw, madeBefore, "a cue already made is unchanged")
        await editor.undo()
        await assertEventually("the previous template is back") { self.storedDuration(h, "wait") == 8 }
        XCTAssertEqual(h.store.model?.cue(made)?.raw, madeBefore)
    }

    /// Show Mode on → the page is locked (inspector and Reset) and the Tools item is off; creating cues is
    /// already refused.
    func testShowModeLocksTheTemplatePageAndRefusesNewCues() async throws {
        let (h, editor, pane) = try await open()
        editor.isLocked = { h.store.showMode }
        pane.select(.wait)
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "wait") == 8 }
        guard case .success = await h.store.setShowMode(true).value else { return XCTFail("show mode") }
        await assertEventually("locked") { pane.inspector.isLocked && !pane.canReset }
        type(pane, .duration, "9")
        try await h.rig.advance(0.1)
        XCTAssertEqual(storedDuration(h, "wait"), 8, "nothing is edited")
        let refused = await editor.add(.wait)
        XCTAssertNil(refused, "creating cues is refused")
    }

    // MARK: Looks

    /// Light and dark mode, narrow window → the Cue Templates page (list and inspector) shows no clipping
    /// at the settings window's least size, for every type, and draws with system colours only.
    func testTheCueTemplatesPageAtTheLeastWindowInLightAndDarkShowsNoClippingAndUsesSystemColours() async throws {
        let rig = try await Rig.open("Demo")
        let wc = WorkspaceWindowController(store: rig.store)
        addTeardownBlock { @MainActor in wc.window?.close() }
        let sc = wc.settingsWindow
        let window = try XCTUnwrap(sc.window)
        addTeardownBlock { @MainActor in sc.close() }
        sc.show(page: .cueTemplates)
        window.orderFront(nil)
        window.setContentSize(window.contentMinSize)
        let pane = sc.templatesPane
        for appearance in [NSAppearance.Name.aqua, .darkAqua] {
            window.appearance = NSAppearance(named: appearance)
            for kind in pane.kinds {
                pane.select(kind)
                for _ in 0..<3 { window.contentView?.layoutSubtreeIfNeeded() }
                XCTAssertEqual(window.contentLayoutRect.width, window.contentMinSize.width, accuracy: 0.5)
                let page = try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
                assertNothingClippedOrOverlapping(in: page, "the \(kind) template in \(appearance.rawValue)")
                let list = try XCTUnwrap(pane.table.enclosingScrollView)
                let content = try XCTUnwrap(window.contentView)
                XCTAssertTrue(
                    content.bounds.contains(content.convert(list.bounds, from: list)), "the list is inside the window")
            }
        }
        // No hard-coded colour: every text colour on the page is a system one.
        func allTexts(_ v: NSView) -> [NSTextField] {
            ((v as? NSTextField).map { [$0] } ?? []) + v.subviews.flatMap(allTexts)
        }
        for field in allTexts(pane.view) {
            if let colour = field.textColor {
                XCTAssertEqual(colour.type, .catalog, "\(field.accessibilityIdentifier())")
            }
        }
        // The page's text follows the appearance: the same label resolves to a light colour in dark mode and a
        // dark one in light mode.
        let intro = try XCTUnwrap(
            allTexts(pane.view).first { $0.accessibilityIdentifier() == AX.settingsTemplateIntro })
        func resolved(_ name: NSAppearance.Name) -> CGFloat {
            var white: CGFloat = -1
            NSAppearance(named: name)?.performAsCurrentDrawingAppearance {
                white = intro.textColor?.usingColorSpace(.deviceGray)?.whiteComponent ?? -1
            }
            return white
        }
        XCTAssertGreaterThan(resolved(.darkAqua), resolved(.aqua), "light text on dark, dark text on light")
    }
}

/// Tools > Edit Template, as the menu bar runs it, in a workspace window on the real engine.
extension PlayheadFlowTests {
    private var templatesDelegate: AppDelegate {
        let d = AppDelegate()
        d.appController = app
        return d
    }

    private func editTemplateItem() throws -> NSMenuItem {
        try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items).first {
                $0.action == #selector(AppDelegate.editCueTemplate(_:))
            })
    }

    /// A cue of the Audio type selected → Tools > Edit Template for Audio Cues → the settings window opens
    /// on the Cue Templates page with that type picked; the item names the selected cue's type and is off
    /// in Show Mode.
    func testTheToolsMenuEditsTheTemplateOfTheSelectedCuesType() async throws {
        let files = try tempFiles(["a.wav"])
        let cues = await wc.editor.addFiles(files, parent: nil, index: 0)
        let cue = try XCTUnwrap(cues.first)
        wc.cueList.selectAsUser([cue])
        let delegate = templatesDelegate
        let item = try editTemplateItem()
        XCTAssertTrue(delegate.validateMenuItem(item), "the item is on with a cue selected")
        XCTAssertEqual(item.title, String(format: loc("menu.tools.editTemplate"), loc(NewCueKind.audio.titleKey)))
        delegate.editCueTemplate(item)
        await assertEventually("the page is up with the type picked") {
            self.wc.settingsWindow.shownPage == .cueTemplates
                && self.wc.settingsWindow.templatesPane.pickedKind == .audio
        }
        XCTAssertEqual(wc.settingsWindow.window?.isVisible, true)
        wc.settingsWindow.close()
        wc.cueList.selectAsUser([])
        XCTAssertFalse(delegate.validateMenuItem(item), "no cue, no type to edit")
        XCTAssertEqual(item.title, loc("menu.tools.editTemplate.none"))
        wc.cueList.selectAsUser([cue])
        await wc.requestShowMode(true)
        XCTAssertFalse(delegate.validateMenuItem(item), "off in Show Mode")
    }
}
