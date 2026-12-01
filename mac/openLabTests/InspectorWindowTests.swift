// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The main inspector popped out into a window of its own and back in, against the real engine with the
/// app's controller (the harness of `ListWindowTests`). Each test is one acceptance flow.
extension ListWindowTests {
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
        // The playhead moves (View > Move Playhead; a GO moves it the same way) and the selection with it.
        wc.cueList.selectAsUser([intro])
        await assertEventually { self.store.playheads[self.list] == self.intro }
        wc.cueList.setPlayhead(fade)
        await assertEventually { self.wc.inspector.selection == [self.fade] }
        XCTAssertEqual(popped.countLabel.stringValue, "1 selected cue")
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
}
