// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// CUE-10: the Cue Templates page and the cues made from a template, on the real engine. Each test is
/// one acceptance flow: the user edits a template on the page (the inspector of the type), then makes
/// cues as the toolbar, menu and Finder drops do, and what is in the workspace is asserted.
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

    /// Wait template duration 8 s: a new Wait cue from the toolbar path takes it; a cue made before does not.
    func testATemplateEditIsWhatANewCueOfTheTypeStartsAs() async throws {
        let (h, editor, pane) = try await open()
        h.vc.select([H.intro])
        let before = await editor.add(.wait)
        let old = try XCTUnwrap(before)
        pane.select(.wait)
        type(pane, .duration, "8")
        await assertEventually("the template is stored") { self.storedDuration(h, "wait") == 8 }
        h.vc.select([H.intro])
        let added = await editor.add(.wait)
        let new = try XCTUnwrap(added)
        XCTAssertEqual(duration(h, new), 8)
        XCTAssertNotEqual(duration(h, old), 8, "a cue made before is unchanged")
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

    /// The Reset button drops the stored template; the type starts as the built-in default again.
    func testResetReturnsTheTypeToTheBuiltInDefault() async throws {
        let (h, _, pane) = try await open()
        pane.select(.wait)
        XCTAssertFalse(pane.canReset, "nothing stored, nothing to reset")
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "wait") == 8 }
        await assertEventually("reset is offered") { pane.canReset }
        pane.resetClicked()
        await assertEventually("dropped") { CueTemplates.stored("wait", in: h.store.model!) == nil }
    }

    /// A value a cue refuses is refused for the template too, and the template is left as it was.
    func testATemplateRefusesWhatACueRefuses() async throws {
        let (h, _, pane) = try await open()
        pane.select(.wait)
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "wait") == 8 }
        type(pane, .duration, "99999999")
        try await h.rig.advance(0.1)
        XCTAssertEqual(storedDuration(h, "wait"), 8, "the refused edit changed nothing")
    }

    /// Show Mode locks the page: the inspector is locked and Reset is off.
    func testShowModeLocksTheTemplatePage() async throws {
        let (h, _, pane) = try await open()
        pane.select(.wait)
        type(pane, .duration, "8")
        await assertEventually("stored") { self.storedDuration(h, "wait") == 8 }
        guard case .success = await h.store.setShowMode(true).value else { return XCTFail("show mode") }
        await assertEventually("locked") { pane.inspector.isLocked && !pane.canReset }
    }

    /// Tools > Edit Template: with a cue selected the page opens on its type.
    func testEditTemplateOfTheSelectedCueOpensItsType() async throws {
        let rig = try await Rig.open("Demo")
        let wc = WorkspaceWindowController(store: rig.store)
        addTeardownBlock { @MainActor in wc.window?.close() }
        wc.cueList.select([H.intro])
        let kind = try XCTUnwrap(wc.selectedTemplateKind)
        XCTAssertEqual(kind, .audio)
        let task = wc.editTemplateOfSelectedCue()
        await task?.value
        XCTAssertEqual(wc.settingsWindow.templatesPane.pickedKind, .audio)
        wc.settingsWindow.close()
    }

    /// Set Default Levels on an Audio cue gives the Audio template's levels.
    func testSetDefaultLevelsTakesTheAudioTemplate() async throws {
        let (h, _, _) = try await open()
        let model = try XCTUnwrap(h.store.model)
        var template = try XCTUnwrap(CueTemplates.shown("audio", in: model)?.raw)
        var kind = try XCTUnwrap(template["kind"])
        var levels = try XCTUnwrap(kind["levels"])
        levels.set("master_db", .double(-6))
        kind.set("levels", levels)
        template.set("kind", kind)
        guard case .success = await h.store.send(command: CueTemplates.setCommand("audio", template)) else {
            return XCTFail("set template")
        }
        let shown = try XCTUnwrap(LevelSet(kind: try XCTUnwrap(CueTemplates.stored("audio", in: h.store.model!))["kind"]!))
        var set = try XCTUnwrap(LevelSet(kind: try XCTUnwrap(h.store.model?.cue(H.intro)?.raw["kind"])))
        set.setDefaults(template: shown)
        XCTAssertEqual(set.master, -6)
        var builtIn = set
        builtIn.setDefaults()
        XCTAssertEqual(builtIn.master, 0)
    }
}
