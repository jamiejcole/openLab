// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// Live fade preview (QLab 5 manual pp. 151, 199): the Tools menu item and a Fade's Preview button
/// are one switch per workspace, on the real engine. One test per acceptance flow of #832 that is
/// about the switch; what is heard and seen on the target is in `InspectorLevelsTests` and
/// `VideoFadeTests`.
@MainActor
final class LiveFadePreviewTests: XCTestCase {
    private var engine: TestEngine!
    private var app: AppController!
    private var defaults: UserDefaults!
    private var suite = ""
    private var oscPort: UInt16 = 0

    override func setUp() async throws {
        oscPort = freeOscPort()
        engine = try await TestEngine.start(settings: Data(#"{"settings_version":1,"osc_port":\#(oscPort)}"#.utf8))
        suite = "openlab-live-fade-test-\(UUID().uuidString)"
        defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        app = AppController(session: session, scheduler: ManualScheduler(), layoutDefaults: defaults)
        app.alerts = ScriptedAlerts()
        session.start()
        await assertEventually { session.appClient.state == .connected }
    }

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        defaults?.removePersistentDomain(forName: suite)
        engine?.stop()
    }

    private func openDemo() async throws -> WorkspaceWindowController {
        let source = try XCTUnwrap(TestEngine.testShows?.appendingPathComponent("Demo"))
        let folder = engine.folder.appendingPathComponent("Show-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: source, to: folder)
        let file = folder.appendingPathComponent("Demo.openlab")
        try editShow(file) { ws in ws.set("id", .string(UUID().uuidString.lowercased())) }
        let before = Set(app.windows.keys)
        await app.openWorkspace(url: file)
        await assertEventually { self.app.windows.count == before.count + 1 }
        let doc = try XCTUnwrap(Set(app.windows.keys).subtracting(before).first)
        let wc = try XCTUnwrap(app.windows[doc])
        await assertEventually { wc.store.model != nil && wc.cueList.listID != nil }
        wc.window?.layoutIfNeeded()
        return wc
    }

    private func toolsItem() throws -> (AppDelegate, NSMenuItem) {
        let delegate = AppDelegate()
        delegate.appController = app
        let menu = try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.tools") })
        let item = try XCTUnwrap(menu.items.first { $0.action == #selector(AppDelegate.toggleLiveFadePreview(_:)) })
        XCTAssertEqual(item.title, loc("menu.tools.liveFadePreview"))
        return (delegate, item)
    }

    /// Whether a Fade's Preview button shows the switch on (no red outline, no cross).
    private func shows(on: Bool, _ wc: WorkspaceWindowController) {
        wc.inspector.setSelection([TestSnapshots.fade])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        let button = wc.inspector.fadePreviewButton
        XCTAssertEqual(button.accessibilityValue() as? String, on ? "1" : "0")
        XCTAssertEqual(button.image == nil, on, "off shows a cross")
    }

    /// Tools menu → Live Fade Preview toggles with a check mark; the Fade's Levels tab Preview button
    /// shows the same state and toggles it too; with two workspaces open each keeps its own state.
    func testToolsMenuLiveFadePreviewTogglesWithACheckMarkTheLevelsTabPreviewButtonSharesItAndEachWorkspaceKeepsItsOwn()
        async throws
    {
        let one = try await openDemo()
        let two = try await openDemo()
        let (delegate, item) = try toolsItem()

        app.keyWindow = { one.window }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .off)
        shows(on: false, one)
        delegate.toggleLiveFadePreview(item)
        await assertEventually { one.store.document?.liveFadePreview == true }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .on, "a check mark")
        shows(on: true, one)

        // The other workspace has its own.
        app.keyWindow = { two.window }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .off)
        shows(on: false, two)
        XCTAssertEqual(two.store.document?.liveFadePreview, false)

        // The button toggles the same switch, and the menu follows.
        app.keyWindow = { one.window }
        one.inspector.fadePreviewButton.performClick(nil)
        await assertEventually { one.store.document?.liveFadePreview == false }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .off)
        shows(on: false, one)
        one.inspector.fadePreviewButton.performClick(nil)
        await assertEventually { one.store.document?.liveFadePreview == true }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .on)
        // Clicking it ran nothing.
        XCTAssertNotEqual(one.store.cueStates[TestSnapshots.fade]?.state, .running)
    }

    /// A remote with Control sends the toggle with no argument: the Tools menu item shows its check
    /// mark and an open Fade's Preview button shows pressed. A read answers on and changes nothing;
    /// argument 0 turns it off and both clear; 1 when already on keeps it; the operator's own switch
    /// from the menu is what a later OSC read answers.
    func testAnOscToggleSwitchesTheToolsMenuItemAndThePreviewButtonAndAReadFollowsTheMenu() async throws {
        let wc = try await openDemo()
        let (delegate, item) = try toolsItem()
        app.keyWindow = { wc.window }
        let remote = try XCTUnwrap(OscTcpClient(port: oscPort))
        XCTAssertEqual(item.state, .off)
        shows(on: false, wc)

        remote.send("/toggleLiveFadePreview")
        await assertEventually("the toggle turned preview on") { wc.store.document?.liveFadePreview == true }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .on, "a check mark")
        shows(on: true, wc)

        remote.send("/liveFadePreview")
        XCTAssertTrue(try XCTUnwrap(remote.reply()).contains("true"), "a read says on")
        XCTAssertEqual(wc.store.document?.liveFadePreview, true, "a read changes nothing")

        remote.send("/liveFadePreview", int: 1)
        remote.send("/liveFadePreview", int: 0)
        await assertEventually("argument 0 turned it off") { wc.store.document?.liveFadePreview == false }
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.state, .off)
        shows(on: false, wc)

        // The operator switches it on from the menu: a read then answers on.
        delegate.toggleLiveFadePreview(item)
        await assertEventually("the menu turned preview on") { wc.store.document?.liveFadePreview == true }
        remote.send("/workspace/Demo/liveFadePreview")
        XCTAssertTrue(try XCTUnwrap(remote.reply()).contains("true"))
    }
}
