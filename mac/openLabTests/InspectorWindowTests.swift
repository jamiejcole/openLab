// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The main inspector popped out into a window of its own and back in, against the real engine with the
/// app's controller (`ListWindowHarness`). Each test is one acceptance flow.
@MainActor
final class InspectorWindowTests: ListWindowHarness {
    private func clickPop() { wc.inspector.popButton.performClick(nil) }

    /// Checklist: Edit Mode, a cue selected, inspector shown → the pop-out button at the right of the tab bar →
    /// the inspector leaves the main window and opens in its own, showing the same tab, titled with the
    /// workspace name and the selected cue; the cue list takes the freed space with nothing clipped.
    func testPopOutLeavesTheMainWindowAndOpensInItsOwnWithTheSameTabAndATitle() async throws {
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        wc.cueList.selectAsUser([intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        let listBefore = wc.cueList.view.frame.height
        let inspectorBefore = wc.inspector.view.frame.height
        XCTAssertEqual(wc.inspector.popButton.accessibilityIdentifier(), AX.inspectorPopOut)
        clickPop()
        let popped = try XCTUnwrap(wc.inspectorWindow)
        XCTAssertTrue(popped.window?.isVisible == true)
        XCTAssertTrue(wc.inspector.view.window === popped.window, "the inspector is in its own window")
        XCTAssertFalse(wc.verticalSplit.arrangedSubviews.contains(wc.inspector.view))
        XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, "triggers")
        XCTAssertEqual(popped.window?.title, "Demo \u{2014} Intro")
        XCTAssertEqual(popped.countLabel.stringValue, "1 selected cue")
        XCTAssertEqual(wc.inspector.popButton.accessibilityIdentifier(), AX.inspectorPopIn)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertGreaterThanOrEqual(
            wc.cueList.view.frame.height, listBefore + inspectorBefore - 2, "the list took the room")
        XCTAssertEqual(
            wc.horizontalSplit.frame.height, wc.verticalSplit.bounds.height, accuracy: 1, "nothing is left empty")
        XCTAssertLessThanOrEqual(wc.topColumn.frame.maxY, wc.horizontalSplit.bounds.maxY + 1, "nor clipped")
    }

    /// Checklist: popped out → another cue is chosen in the main window (click, arrow keys, playhead after GO) →
    /// the popped-out inspector follows; several cues selected show their common fields and the count.
    func testThePoppedOutInspectorFollowsTheSelectionAndCountsSeveralCues() async throws {
        wc.cueList.selectAsUser([intro])
        clickPop()
        let popped = try XCTUnwrap(wc.inspectorWindow)
        wc.cueList.selectAsUser([fade])
        XCTAssertEqual(wc.inspector.selection, [fade])
        XCTAssertEqual(popped.window?.title, "Demo \u{2014} fade and stop Intro")
        wc.cueList.selectAdjacent(by: -1)
        XCTAssertEqual(wc.inspector.selection, [intro], "an arrow key")
        wc.cueList.selectAsUser([intro, fade])
        XCTAssertEqual(popped.countLabel.stringValue, "2 selected cues")
        XCTAssertTrue(wc.inspector.isBatch, "common fields")
        // GO moves the playhead on, and the selection and the popped-out inspector with it.
        wc.cueList.selectAsUser([intro])
        // The click's move of the playhead is sent from a task: it goes out before the GO.
        await settle()
        _ = await store.client.send({ .request(id: $0, .listPatchMappings) })
        await assertEventually { self.store.engineHeads[self.list] == self.intro }
        keyDoc = app.windows.keys.first
        await app.perform(.go).value
        try await real.advance(seconds: 0.05)
        await assertEventually {
            self.store.cueStates[self.intro]?.state == .running && self.store.playheads[self.list] == self.fade
        }
        await assertEventually("the inspector followed the playhead") { self.wc.inspector.selection == [self.fade] }
        XCTAssertEqual(wc.cueList.selectedIDs(), [fade])
        XCTAssertEqual(popped.window?.title, "Demo \u{2014} fade and stop Intro")
        XCTAssertEqual(popped.countLabel.stringValue, "1 selected cue")
    }

    /// The popped-out window cannot be made smaller than the docked inspector's least size (the least workspace
    /// window's width, the inspector's least height), so its tabs draw whole as they do docked.
    func testThePoppedOutInspectorKeepsTheDockedInspectorsLeastSize() async throws {
        wc.cueList.selectAsUser([intro])
        clickPop()
        let popped = try XCTUnwrap(wc.inspectorWindow?.window)
        XCTAssertEqual(popped.contentMinSize.width, try XCTUnwrap(wc.window).minSize.width)
        XCTAssertEqual(
            popped.contentMinSize.height,
            WorkspaceWindowController.minInspectorHeight + InspectorWindowController.footerHeight)
        XCTAssertGreaterThanOrEqual(popped.contentLayoutRect.width, popped.contentMinSize.width, "it opens no smaller")
        // At that size the Basics tab's target row lies inside the inspector, as docked at the least window.
        popped.setContentSize(popped.contentMinSize)
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        popped.contentView?.layoutSubtreeIfNeeded()
        let path = wc.inspector.targetPath
        XCTAssertFalse(path.isHiddenOrHasHiddenAncestor)
        let frame = path.convert(path.bounds, to: wc.inspector.view)
        XCTAssertGreaterThan(frame.width, 100, "the path keeps its room")
        XCTAssertLessThanOrEqual(frame.maxX, wc.inspector.view.bounds.maxX + 0.5)
    }

    /// Checklist: popped out → a field is edited there → the cue's row redraws at once; Undo in either window
    /// undoes it in one step.
    func testAnEditInThePoppedOutInspectorRedrawsTheRowAndUndoIsOneStep() async throws {
        wc.cueList.selectAsUser([intro])
        clickPop()
        let popped = try XCTUnwrap(wc.inspectorWindow)
        wc.inspector.nameField.stringValue = "Overture"
        wc.inspector.commit(.name)
        await assertEventually { (try? self.nameText(self.wc.cueList, self.intro)) == "Overture" }
        keyWindowOverride = popped.window
        XCTAssertTrue(app.undoController === wc, "Undo from the inspector window is the workspace's")
        await app.undoController?.editor.undo()
        await assertEventually { (try? self.nameText(self.wc.cueList, self.intro)) == "Intro" }
    }

    /// Popped out with the Basics tab in front, hidden and shown again → its window is the key one → Space is GO,
    /// not a space in the box that comes first; a box clicked into keeps it.
    func testSpaceIsGOFromTheInspectorPoppedOutAndShownAgain() async throws {
        wc.cueList.selectAsUser([intro])
        await assertEventually { self.wc.store.engineHeads[self.list] == self.intro }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        clickPop()
        let window = try XCTUnwrap(wc.inspectorWindow?.window)
        keyWindowOverride = window
        app.isTextEditing = { (window.firstResponder as? NSText)?.isEditable == true }
        let space = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: " ", charactersIgnoringModifiers: " ", isARepeat: false, keyCode: 49))
        XCTAssertFalse(window.firstResponder is NSText, "no box has the caret")
        wc.setVisible(.inspector, false)
        XCTAssertFalse(window.isVisible)
        wc.setVisible(.inspector, true)
        XCTAssertTrue(window.isVisible)
        XCTAssertFalse(window.firstResponder is NSText, "nor when it is shown again")
        XCTAssertNil(app.handleKeyDown(space), "GO takes it")
        await assertEventually { self.wc.store.cueStates[self.intro]?.state.isActive == true }
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        XCTAssertNotNil(app.handleKeyDown(space), "typed in the box")
    }

    /// Checklist: popped out → its pop-in button → the inspector returns under the list at its previous height
    /// and tab; the separate window is gone.
    func testPopInReturnsTheInspectorAtItsHeightAndTab() async throws {
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        wc.cueList.selectAsUser([intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        let height = wc.inspector.view.frame.height
        clickPop()
        let poppedWindow = try XCTUnwrap(wc.inspectorWindow?.window)
        clickPop()
        XCTAssertNil(wc.inspectorWindow)
        XCTAssertFalse(poppedWindow.isVisible, "the separate window is gone")
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(wc.inspector.view.window === wc.window)
        XCTAssertTrue(wc.verticalSplit.arrangedSubviews.contains(wc.inspector.view))
        XCTAssertEqual(wc.inspector.view.frame.height, height, accuracy: 2)
        XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, "triggers")
        XCTAssertFalse(wc.inspector.view.isHidden)
        // The window's red button does the same.
        clickPop()
        let again = try XCTUnwrap(wc.inspectorWindow?.window)
        again.performClose(nil)
        XCTAssertNil(wc.inspectorWindow)
        XCTAssertTrue(wc.inspector.view.window === wc.window)
    }

    /// Checklist: popped out → Show Mode → the popped-out inspector is disabled as the docked one is; leaving
    /// Show Mode enables it again.
    func testShowModeDisablesThePoppedOutInspector() async throws {
        wc.cueList.selectAsUser([intro])
        clickPop()
        let popped = try XCTUnwrap(wc.inspectorWindow)
        XCTAssertTrue(wc.inspector.nameField.isEnabled)
        await wc.requestShowMode(true)
        await assertEventually { self.wc.isShowMode }
        XCTAssertTrue(popped.window?.isVisible == true, "the window stays")
        XCTAssertTrue(wc.inspector.isLocked)
        XCTAssertFalse(wc.inspector.nameField.isEnabled, "its fields are disabled")
        XCTAssertFalse(wc.inspector.view.isHidden)
        await wc.requestShowMode(false)
        await assertEventually { !self.wc.isShowMode }
        XCTAssertTrue(wc.inspector.nameField.isEnabled)
        XCTAssertTrue(popped.window?.isVisible == true)
    }

    /// Checklist: popped out → the workspace is closed → the inspector window closes with it, no orphan window;
    /// Quit asks to save once.
    func testClosingTheWorkspaceClosesThePoppedOutInspector() async throws {
        wc.cueList.selectAsUser([intro])
        clickPop()
        let popped = try XCTUnwrap(wc.inspectorWindow?.window)
        // Closed with its window.
        guard case .success = await store.send(command: .setProperty(fade, .notes("unsaved"))) else {
            return XCTFail("edit")
        }
        await assertEventually { self.store.document?.dirty == true }
        alerts.saveChoices = [.dontSave]
        let closed = await app.closeWorkspace(store)
        XCTAssertTrue(closed)
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("unsaved:") }.count, 1, "asked to save once")
        XCTAssertFalse(popped.isVisible, "no orphan window")
        XCTAssertTrue(NSApp.windows.filter { $0.identifier?.rawValue == AX.inspectorWindow && $0.isVisible }.isEmpty)
    }

    /// Checklist (the same flow, by Quit): popped out with an unsaved change → Quit → one question to save,
    /// and the inspector window goes with the workspace.
    func testQuitWithThePoppedOutInspectorAsksToSaveOnce() async throws {
        wc.cueList.selectAsUser([intro])
        clickPop()
        let popped = try XCTUnwrap(wc.inspectorWindow?.window)
        guard case .success = await store.send(command: .setProperty(fade, .notes("unsaved"))) else {
            return XCTFail("edit")
        }
        await assertEventually { self.store.document?.dirty == true }
        alerts.saveChoices = [.dontSave]
        let quits = await app.prepareToQuit()
        XCTAssertTrue(quits, "the app may quit")
        XCTAssertTrue(app.windows.isEmpty, "the quit closed the workspace")
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("unsaved:") }.count, 1, "asked to save once")
        XCTAssertFalse(popped.isVisible, "no orphan window")
    }
}
