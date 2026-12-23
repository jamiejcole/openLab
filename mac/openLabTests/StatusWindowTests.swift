// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// DX-01, DX-02: the workspace status window against the real engine: one window for the live
/// warnings, the show log and the workspace's info, opened by its shortcut or by a click on the
/// footer's warnings button; the log is one of its pages, there is no separate command for it.
@MainActor
final class StatusWindowTests: XCTestCase {
    private let radio = TestSnapshots.radio

    /// The demo show on the real engine (its Radio cue's file is missing), its window shown.
    private func open() async throws -> (Rig, WorkspaceWindowController) {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        wc.showWindow(nil)
        addTeardownBlock { @MainActor in wc.window?.close() }
        await assertEventually("the footer counts the missing file") { !wc.footer.warningsButton.isHidden }
        return (rig, wc)
    }

    /// Flow: Window menu → no separate log command; the log is reached from the status window's tabs.
    func testTheWindowMenuHasNoLogCommandAndLogsIsATabOfTheStatusWindow() async throws {
        let (_, wc) = try await open()
        let window = MainMenu.make().windows
        XCTAssertFalse(window.items.contains { $0.title == "Show Log" || $0.title == loc("log.title") })
        XCTAssertFalse(window.items.contains { $0.action == NSSelectorFromString("showLog:") })
        await wc.showWorkspaceStatus().value
        let status = try XCTUnwrap(wc.existingStatusWindow)
        XCTAssertTrue(status.tabs.tabViewItems.contains { ($0.identifier as? String) == "logs" })
        status.tabs.selectTabViewItem(withIdentifier: StatusWindowController.Page.logs.rawValue)
        XCTAssertEqual(status.page, .logs)
        XCTAssertTrue(status.logs.table.window != nil || status.logs.table.superview != nil, "the page holds the log")
    }

    /// Flow: the status shortcut, and a click on the footer's warnings button → one status window
    /// with warnings, the log and workspace info.
    func testTheStatusShortcutAndTheFootersWarningMarkOpenOneWindowWithWarningsLogsAndInfo() async throws {
        let (rig, wc) = try await open()
        // The shortcut is Window's Workspace Status item on Shift-Command-W.
        let item = try XCTUnwrap(
            MainMenu.make().windows.items.first { $0.action == #selector(AppDelegate.showWorkspaceStatus(_:)) })
        XCTAssertEqual(item.title, loc("menu.window.status"))
        XCTAssertEqual(item.keyEquivalent, "W")
        XCTAssertNil(wc.existingStatusWindow)

        await wc.showWorkspaceStatus().value
        let status = try XCTUnwrap(wc.existingStatusWindow)
        XCTAssertTrue(status.window?.isVisible == true)
        XCTAssertEqual(status.page, .warnings)
        XCTAssertEqual(
            status.tabs.tabViewItems.map(\.label), StatusWindowController.Page.allCases.map { loc($0.titleKey) })
        XCTAssertTrue(status.warnings.rows.contains { $0.cue == radio }, "the missing file's cue is listed")

        // The footer's warnings button opens the same window on Warnings; Logs is a tab of it.
        status.tabs.selectTabViewItem(withIdentifier: StatusWindowController.Page.info.rawValue)
        wc.footer.warningsButton.performClick(nil)
        XCTAssertTrue(wc.existingStatusWindow === status, "one window")
        XCTAssertEqual(status.page, .warnings)
        await status.present(.logs).value
        XCTAssertTrue(wc.existingStatusWindow === status, "still one window")
        XCTAssertEqual(status.page, .logs)
        XCTAssertTrue(status.logs.isOpen(), "the log page counts as open")
        XCTAssertEqual(status.window?.title, String(format: loc("status.title.workspace"), wc.workspaceName))

        // The Info page names the workspace and its id as OSC writes it, and copies the id.
        status.tabs.selectTabViewItem(withIdentifier: StatusWindowController.Page.info.rawValue)
        let id = try XCTUnwrap(rig.store.model?.id.raw.uppercased())
        XCTAssertEqual(status.idValue.stringValue, id)
        XCTAssertEqual(status.nameValue.stringValue, rig.store.model?.name)
        XCTAssertEqual(status.fileValue.stringValue, rig.store.document?.path ?? loc("status.info.notSaved"))
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-status-\(UUID().uuidString)"))
        status.pasteboard = board
        status.copyIDButton.performClick(nil)
        XCTAssertEqual(board.string(forType: .string), id)

        // It goes with its workspace window.
        wc.window?.close()
        XCTAssertFalse(status.window?.isVisible == true)
    }

    /// The words of a log row stand in the middle of its height, not at its top close under the titles.
    func testALogRowsWordsStandInTheMiddleOfTheRow() async throws {
        let (_, wc) = try await open()
        await wc.showWorkspaceStatus().value
        let status = try XCTUnwrap(wc.existingStatusWindow)
        await status.present(.logs).value
        let table = status.logs.table
        await assertEventually("records are listed") { table.numberOfRows > 0 }
        for column in 0..<table.numberOfColumns {
            let cell = try XCTUnwrap(table.view(atColumn: column, row: 0, makeIfNecessary: true))
            status.window?.layoutIfNeeded()
            let label = try XCTUnwrap(cell as? NSTextField ?? (cell as? NSTableCellView)?.textField)
            // A label draws its one line from its top, so its own height must be that line's.
            let line = try XCTUnwrap(label.cell).cellSize.height
            XCTAssertEqual(label.frame.height, line, accuracy: 1, "column \(column)")
            let words = table.convert(label.bounds, from: label)
            XCTAssertEqual(words.midY, table.rect(ofRow: 0).midY, accuracy: 1, "column \(column)")
        }
    }

    /// Checklist: a warning's row selects its cue (and leaves the playhead alone).
    func testAWarningsRowSelectsItsCue() async throws {
        let (rig, wc) = try await open()
        let playheads = rig.store.playheads
        await wc.showWorkspaceStatus().value
        let status = try XCTUnwrap(wc.existingStatusWindow)
        let row = try XCTUnwrap(status.warnings.rows.firstIndex { $0.cue == radio })
        XCTAssertTrue(status.warnings.choose(row: row))
        await assertEventually("the cue is selected") { wc.cueList.selectedIDs() == [self.radio] }
        XCTAssertEqual(rig.store.playheads, playheads, "a click in a list of warnings never moves GO")
    }

    /// Flow: a click on the Warnings window makes it a window that can be key (so openLab becomes
    /// the active app) and Command-W closes it, not the workspace.
    func testTheStatusWindowCanTakeTheKeysOnAClickAndCommandWClosesOnlyIt() async throws {
        let (_, wc) = try await open()
        await wc.showWorkspaceStatus().value
        let status = try XCTUnwrap(wc.existingStatusWindow)
        let panel = try XCTUnwrap(status.window as? NSPanel)
        XCTAssertTrue(panel.canBecomeKey, "a click can make it key")
        XCTAssertFalse(panel.styleMask.contains(.nonactivatingPanel), "a click activates openLab")
        XCTAssertFalse(panel.becomesKeyOnlyIfNeeded, "a click on its text or list makes it key")
        XCTAssertFalse(panel.hidesOnDeactivate)
        XCTAssertTrue(panel.isFloatingPanel)

        // The unit-test host is never the active app, so the window cannot actually be made key here:
        // File > Close acts on the key window, which a click now makes this one, and closes it alone.
        XCTAssertTrue(panel.styleMask.contains(.closable))
        panel.performClose(nil)
        XCTAssertFalse(panel.isVisible, "Close closed the status window")
        XCTAssertTrue(wc.window?.isVisible == true, "and left the workspace open")
    }

    /// Flow (#812 D1): the footer's warnings button opens the status window as the key window (so
    /// Command-W closes it with no click first); the test host is never the active app, where no
    /// window can be key, so the call that makes it key is recorded.
    func testOpeningTheStatusWindowFromTheFooterBringsItUpAsTheKeyWindow() async throws {
        let (_, wc) = try await open()
        let status = wc.statusWindow
        var broughtUp: [NSWindow] = []
        status.bringUp = { broughtUp.append($0) }
        wc.footer.warningsButton.performClick(nil)
        XCTAssertEqual(broughtUp.count, 1)
        XCTAssertTrue(broughtUp.first === status.window, "the status window itself is made key")
        let panel = try XCTUnwrap(status.window)
        XCTAssertTrue(panel.canBecomeKey)
        XCTAssertEqual(status.page, .warnings)
        // Command-W reaches the key window: File > Close closes it and leaves the workspace.
        panel.makeKeyAndOrderFront(nil)
        panel.performClose(nil)
        XCTAssertFalse(panel.isVisible)
        XCTAssertTrue(wc.window?.isVisible == true)
    }

    /// The Logs page opens on the newest record, not the oldest, when there are more than fit: from
    /// the menu's page and from a click on its tab, scrolled up before or not.
    func testTheLogsPageOpensAtTheNewestRecord() async throws {
        let (rig, wc) = try await open()
        // The window is made first, so it hears the records; they are numbered above the engine's own.
        let status = wc.statusWindow
        let base = rig.store.logSeq + 1000
        for i in 1...120 {
            let json =
                #"{"type":"log_entry","seq":\#(base + UInt64(i)),"entry":{"time_ms":1,"level":"info","kind":"cue_fail","message":"record \#(i)"}}"#
            _ = rig.store.engineClient(rig.store.client, didReceive: try ServerMessage.decode(json))
        }
        await wc.showWorkspaceStatus().value
        let logs = status.logs
        func showsNewest() -> Bool {
            status.window?.layoutIfNeeded()
            let rows = logs.table.rows(in: logs.table.visibleRect)
            return !logs.visible.isEmpty && NSLocationInRange(logs.visible.count - 1, rows)
        }
        await status.present(.logs).value
        XCTAssertGreaterThan(logs.visible.count, 60)
        XCTAssertTrue(showsNewest(), "shows \(logs.table.rows(in: logs.table.visibleRect)) of \(logs.visible.count)")
        logs.table.scrollRowToVisible(0)
        status.tabs.selectTabViewItem(withIdentifier: StatusWindowController.Page.warnings.rawValue)
        status.tabs.selectTabViewItem(withIdentifier: StatusWindowController.Page.logs.rawValue)
        XCTAssertTrue(showsNewest(), "a click on the tab")
    }
}
