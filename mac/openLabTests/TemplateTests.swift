// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// WS-05: workspace templates through the app's own windows, on the real engine.
@MainActor
final class TemplateTests: XCTestCase {
    private var engine: TestEngine?
    private var app: AppController?
    private var alerts: ScriptedAlerts?
    private var menuDelegate: AppDelegate?

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        menuDelegate = nil
        engine?.stop()
        engine = nil
    }

    // MARK: Helpers

    private func startApp() async throws -> AppController {
        let engine = try await TestEngine.start()
        self.engine = engine
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        let app = AppController(session: session, scheduler: ManualScheduler())
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        self.alerts = alerts
        self.app = app
        session.start()
        await assertEventually { session.appClient.state == .connected }
        return app
    }

    private var templates: TemplateCenter { app!.templates }
    private var folder: URL { engine!.support.appendingPathComponent("openLab/Templates") }

    private func file(_ name: String) -> URL { folder.appendingPathComponent("\(name).openlab") }

    /// Opens a copy of a test show as the operator's File > Open does; its window.
    private func openShow(_ name: String) async throws -> (WorkspaceWindowController, URL) {
        let app = try XCTUnwrap(app)
        let copy = engine!.folder.appendingPathComponent("show-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: XCTUnwrap(TestEngine.testShows).appendingPathComponent(name), to: copy)
        let before = app.windows.count
        await app.openWorkspace(url: copy.appendingPathComponent("\(name).openlab"))
        await assertEventually { app.windows.count == before + 1 && app.allWindows.last?.store.model != nil }
        return (try XCTUnwrap(app.allWindows.last), copy)
    }

    /// The window that appears while `action` runs, with its model.
    private func opening(_ action: () async -> Void) async throws -> WorkspaceWindowController {
        let app = try XCTUnwrap(app)
        let before = Set(app.windows.keys)
        await action()
        await assertEventually {
            app.windows.contains { !before.contains($0.key) && $0.value.store.model != nil }
        }
        return try XCTUnwrap(app.windows.first { !before.contains($0.key) }?.value)
    }

    private func saveAsTemplate(_ wc: WorkspaceWindowController, _ name: String) async throws {
        templates.showSaveAs(for: wc)
        let saver = try XCTUnwrap(templates.saver)
        type(name, in: saver)
        let save = try XCTUnwrap(saver.acceptButton)
        XCTAssertTrue(save.isEnabled)
        save.performClick(nil)
        await assertEventually("the sheet closes") { self.templates.saver == nil && !self.templates.busy }
    }

    private func type(_ text: String, in saver: TemplateWindowController) {
        saver.nameField.stringValue = text
        saver.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: saver.nameField))
    }

    private func tile(_ title: String, in window: TemplateWindowController) async throws -> TemplateTile {
        await assertEventually("\(title) is listed") { window.grid.tiles.contains { $0.item.title == title } }
        return try XCTUnwrap(window.grid.tiles.first { $0.item.title == title })
    }

    /// A press where the tile is drawn, on whatever view is under it.
    private func click(_ tile: TemplateTile, count: Int = 1) throws {
        let window = try XCTUnwrap(tile.window)
        window.contentView?.layoutSubtreeIfNeeded()
        let point = tile.convert(NSPoint(x: tile.bounds.midX, y: tile.bounds.midY), to: nil)
        let content = try XCTUnwrap(window.contentView)
        let hit = try XCTUnwrap(content.hitTest(content.superview?.convert(point, from: nil) ?? point))
        XCTAssertTrue(hit === tile, "the press lands on the tile, not on \(hit)")
        let event = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: point, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: count, pressure: 1))
        hit.mouseDown(with: event)
    }

    private func newFromChooser(_ title: String) async throws -> WorkspaceWindowController {
        templates.showNew()
        let chooser = try XCTUnwrap(templates.chooser)
        try click(try await tile(title, in: chooser))
        return try await opening { chooser.acceptButton?.performClick(nil) }
    }

    private func manager() throws -> TemplateWindowController {
        templates.showManage()
        return try XCTUnwrap(templates.manager)
    }

    private func setDefault(_ title: String) async throws {
        let manager = try manager()
        try click(try await tile(title, in: manager))
        manager.defaultButton?.performClick(nil)
        await assertEventually("\(title) is marked the default") {
            manager.grid.tiles.contains {
                $0.item.title == title && $0.markLabel.stringValue == loc("template.mark.default")
            }
        }
    }

    private func delete(_ title: String) async throws {
        let manager = try manager()
        try click(try await tile(title, in: manager))
        manager.deleteButton?.performClick(nil)
        let question = try XCTUnwrap(templates.deleteQuestion, "Delete asks first")
        question.alert.buttons[0].performClick(nil)
        await assertEventually { !manager.grid.tiles.contains { $0.item.title == title } }
    }

    private func listNames(_ wc: WorkspaceWindowController) -> [String] {
        wc.store.model?.cueLists.map(\.name) ?? []
    }

    private func go(_ wc: WorkspaceWindowController) async throws -> ModelID {
        let cue = try XCTUnwrap(wc.store.model?.cueLists.first?.cues.first?.id)
        await app!.go(wc.store)
        await assertEventually {
            try? await self.engine!.advance(frames: 4800)
            return wc.store.cueStates[cue]?.state == .running
        }
        return cue
    }

    private func running(_ wc: WorkspaceWindowController, _ cue: ModelID) -> Bool {
        wc.store.cueStates[cue]?.state == .running
    }

    private func mapping(_ wc: WorkspaceWindowController) async -> [PatchMapping?] {
        guard case .success(let ok) = await wc.store.client.send({ .request(id: $0, .listPatchMappings) }),
            case .patchMappings(let entries)? = ok.data
        else { return [] }
        return entries.map(\.mapping)
    }

    // MARK: Flows

    func testFlow1SaveAndReuse() async throws {
        let app = try await startApp()
        let (original, _) = try await openShow("Demo")
        let model = try XCTUnwrap(original.store.model)
        guard
            case .success = await original.store.send(
                command: .addCueList(id: ModelID(UUID().uuidString.lowercased()), name: "Interval", index: 1))
        else { return XCTFail("add list") }
        var fade = try XCTUnwrap(CueTemplates.shownJSON("fade", in: model))
        fade["kind"]?["duration"] = .double(7)
        guard case .success = await original.store.send(command: CueTemplates.setCommand("fade", fade)) else {
            return XCTFail("template")
        }
        let patch = try XCTUnwrap(model.patches.first?.id)
        let chosen = PatchMapping(device: TestEngine.deviceNames[0], channels: [1, 0])
        guard case .success = await original.store.setPatchMapping(patch, chosen) else { return XCTFail("map") }
        await assertEventually { original.store.document?.dirty == true && self.listNames(original).count == 2 }
        let title = try XCTUnwrap(original.window?.title)

        try await saveAsTemplate(original, "House")
        XCTAssertEqual(original.window?.title, title)
        XCTAssertEqual(original.store.document?.dirty, true)
        XCTAssertNil(original.window?.attachedSheet)

        let copy = try await newFromChooser("House")
        XCTAssertNil(templates.chooser, "the chooser closed")
        XCTAssertNil(copy.store.document?.path)
        XCTAssertEqual(copy.store.document?.dirty, false)
        XCTAssertEqual(listNames(copy), listNames(original))
        XCTAssertEqual(
            copy.store.model?.cueLists.first?.cues.map(\.id), original.store.model?.cueLists.first?.cues.map(\.id))
        let added = await copy.editor.add(.fade)
        let id = try XCTUnwrap(added)
        await assertEventually { copy.store.model?.cue(id) != nil }
        XCTAssertEqual(copy.store.model?.cue(id)?.raw["kind"]?["duration"]?.doubleValue, 7)
        let mapped = await mapping(copy)
        XCTAssertEqual(mapped.first ?? nil, chosen)
        XCTAssertEqual(app.windows.count, 2)
    }

    func testFlow2Replace() async throws {
        _ = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        let first = try Data(contentsOf: file("House"))
        guard
            case .success = await wc.store.send(
                command: .addCueList(id: ModelID(UUID().uuidString.lowercased()), name: "Added", index: 1))
        else { return XCTFail("add list") }
        await assertEventually { self.listNames(wc).count == 2 }

        templates.showSaveAs(for: wc)
        let saver = try XCTUnwrap(templates.saver)
        XCTAssertEqual(saver.acceptButton?.isEnabled, false, "no name yet")
        type("a/b", in: saver)
        saver.acceptButton?.performClick(nil)
        await assertEventually("the reason is shown") { !saver.messageLabel.isHidden && !self.templates.busy }
        XCTAssertTrue(saver.messageLabel.stringValue.hasPrefix("That name cannot be used."))
        XCTAssertNotNil(templates.saver)

        // Picking the template fills its name; the same name in other case asks too.
        try click(try await tile("House", in: saver))
        XCTAssertEqual(saver.nameField.stringValue, "House")
        for (answer, name) in [(1, "House"), (0, "HOUSE")] {
            type(name, in: saver)
            saver.acceptButton?.performClick(nil)
            await assertEventually("a replace question") { saver.window?.attachedSheet != nil }
            XCTAssertEqual(try Data(contentsOf: file("House")), first, "nothing replaced before the answer")
            let alert = try XCTUnwrap(saver.window?.attachedSheet)
            let buttons = buttons(in: alert.contentView)
            let title = answer == 0 ? loc("template.replace") : loc("template.cancel")
            try XCTUnwrap(buttons.first { $0.title == title }).performClick(nil)
            await assertEventually { saver.window?.attachedSheet == nil }
            if answer == 1 {
                XCTAssertNotNil(templates.saver, "Cancel leaves the sheet and the template")
                XCTAssertEqual(try Data(contentsOf: file("House")), first)
            }
        }
        await assertEventually { self.templates.saver == nil && !self.templates.busy }
        XCTAssertNotEqual(try Data(contentsOf: file("House")), first)
        let copy = try await newFromChooser(templates.listing.entries[0].name)
        XCTAssertEqual(listNames(copy).last, "Added")
    }

    private func buttons(in view: NSView?) -> [NSButton] {
        guard let view else { return [] }
        return ((view as? NSButton).map { [$0] } ?? []) + view.subviews.flatMap { buttons(in: $0) }
    }

    func testFlow3Default() async throws {
        let app = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        try await setDefault("House")
        let launcher = app.launcher
        app.showLauncher()
        await assertEventually("New names the default") {
            self.buttons(in: launcher.window?.contentView)
                .contains { $0.attributedTitle.string.contains("A copy of “House”") }
        }
        XCTAssertEqual(launcher.templates.first { $0.isDefault }?.title, "House")

        // Command-N, the New button and the launch choice all open a copy.
        let byKey = try await opening { await app.newWorkspace() }
        let new = try XCTUnwrap(
            buttons(in: launcher.window?.contentView).first { $0.accessibilityIdentifier() == AX.launcherNew })
        let byButton = try await opening { new.performClick(nil) }
        let atLaunch = try await opening { await app.createWorkspace() }
        for copy in [byKey, byButton, atLaunch] {
            XCTAssertEqual(
                copy.store.model?.cueLists.first?.cues.map(\.id), wc.store.model?.cueLists.first?.cues.map(\.id))
        }

        try await setDefault(loc("template.blank"))
        let blank = try await opening { await app.newWorkspace() }
        XCTAssertEqual(blank.store.model?.cueCount, 0)
    }

    func testFlow4DefaultGoneWhileACuePlays() async throws {
        let app = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        try await setDefault("House")
        let cue = try await go(wc)
        try FileManager.default.removeItem(at: file("House"))

        let blank = try await opening { await app.newWorkspace() }
        XCTAssertEqual(blank.store.model?.cueCount, 0)
        await assertEventually("the footer names the template") {
            blank.footer.noticeLabel.stringValue.contains("House")
        }
        let said = blank.footer.noticeLabel.stringValue
        XCTAssertTrue(
            said.hasPrefix("\(loc("template.blank")) opened"), "said first, so a narrow footer still says it: \(said)")
        XCTAssertEqual(said.components(separatedBy: "House").count, 2, "the template is named once")
        // Its Warnings row says what to do, then what happened: not one thing twice.
        let row = try XCTUnwrap(
            WarningRows.make(store: blank.store).first { $0.title.contains("Organize Templates") })
        XCTAssertFalse(row.title.contains(loc("template.blank")) || row.title.contains("blank"))
        XCTAssertEqual(row.detail, said)
        XCTAssertTrue(running(wc, cue), "the cue goes on playing")
        XCTAssertTrue(alerts?.errors.isEmpty == true, "nothing modal")
    }

    func testFlow5Damaged() async throws {
        _ = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        try Data("not a show".utf8).write(to: file("Broken"))

        let manager = try manager()
        let broken = try await tile("Broken", in: manager)
        XCTAssertEqual(broken.markLabel.stringValue, loc("template.mark.invalid"))
        try click(broken)
        XCTAssertEqual(manager.defaultButton?.isEnabled, false)
        XCTAssertEqual(manager.deleteButton?.isEnabled, true)

        templates.showNew()
        let chooser = try XCTUnwrap(templates.chooser)
        try click(try await tile("Broken", in: chooser))
        XCTAssertNil(chooser.selection)
        XCTAssertEqual(chooser.acceptButton?.isEnabled, false)
        let copy = try await newFromChooser("House")
        XCTAssertEqual(listNames(copy), listNames(wc))
    }

    func testFlow6RenameAndDelete() async throws {
        _ = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        try await saveAsTemplate(wc, "Other")
        try await setDefault("House")
        let manager = try manager()

        try click(try await tile(loc("template.blank"), in: manager))
        XCTAssertEqual(manager.renameButton?.isEnabled, false)
        XCTAssertEqual(manager.deleteButton?.isEnabled, false)

        try click(try await tile("House", in: manager))
        manager.renameButton?.performClick(nil)
        let box = try XCTUnwrap(templates.renamer)
        XCTAssertEqual(box.field.stringValue, "House")
        box.field.stringValue = "other"
        box.renameButton.performClick(nil)
        await assertEventually("refused") { !box.messageLabel.isHidden && !self.templates.busy }
        XCTAssertEqual(box.messageLabel.stringValue, loc("template.error.exists"))
        box.field.stringValue = "Studio"
        box.renameButton.performClick(nil)
        await assertEventually { self.templates.renamer == nil && !self.templates.busy }
        let studio = try await tile("Studio", in: manager)
        XCTAssertEqual(studio.markLabel.stringValue, loc("template.mark.default"), "renaming keeps it the default")

        try click(studio)
        manager.deleteButton?.performClick(nil)
        try XCTUnwrap(templates.deleteQuestion).alert.buttons[1].performClick(nil)
        XCTAssertNil(templates.deleteQuestion)
        XCTAssertTrue(FileManager.default.fileExists(atPath: file("Studio").path), "Cancel keeps it")
        try await delete("Studio")
        await assertEventually("Blank is the default again") {
            manager.grid.tiles.first?.markLabel.stringValue == loc("template.mark.default")
        }
    }

    func testFlow7Media() async throws {
        let app = try await startApp()
        let (wc, show) = try await openShow("Demo")
        let audio = try XCTUnwrap(
            wc.store.model?.cueLists.first?.cues.first { $0.raw["kind"]?["media"]?.stringValue != nil })
        try await saveAsTemplate(wc, "House")
        let copy = try await newFromChooser("House")
        let reference = try XCTUnwrap(copy.store.model?.cue(audio.id)?.raw["kind"]?["media"]?.stringValue)
        XCTAssertTrue(reference.hasSuffix("\(show.lastPathComponent)/media/a.wav") && reference.hasPrefix("/"))
        XCTAssertNil(copy.store.problems[audio.id])

        let moved = engine!.folder.appendingPathComponent("moved-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.moveItem(at: show.appendingPathComponent("media"), to: moved)
        let broken = try await newFromChooser("House")
        await assertEventually("the cue shows broken") {
            try? await self.engine!.advance(frames: 4800)
            return broken.store.problems[audio.id] != nil
        }
        app.pickFolderURL = { moved }
        let tool = broken.missingFiles
        tool.presentSheet = { _ in }
        await app.findMissingFiles(on: broken.store)
        await assertEventually { !tool.isBusy && tool.relinkButton.isEnabled }
        tool.relinkButton.performClick(nil)
        await assertEventually("relinking fixes it") {
            try? await self.engine!.advance(frames: 0)
            return broken.store.problems[audio.id] == nil
        }
    }

    func testFlow8LauncherAndNarrowWindow() async throws {
        let app = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        for n in 10..<30 {
            try FileManager.default.copyItem(at: file("House"), to: file("Spare \(n)"))
        }
        let doc = try XCTUnwrap(app.session.doc(of: wc.store))
        _ = await app.session.close(doc: doc, discardChanges: true)
        await assertEventually { app.windows.isEmpty }
        let launcher = app.launcher
        app.showLauncher()
        launcher.show(tab: 1)
        await assertEventually { launcher.templates.count == 22 }

        let window = try XCTUnwrap(launcher.window)
        window.setContentSize(LauncherWindowController.leastSize)
        window.contentView?.layoutSubtreeIfNeeded()
        let content = try XCTUnwrap(window.contentView)
        for control in [launcher.tabs, launcher.manageButton, launcher.primaryButton] as [NSControl] {
            let frame = control.convert(control.bounds, to: content)
            XCTAssertTrue(content.bounds.contains(frame), "\(control) is whole: \(frame)")
            XCTAssertGreaterThanOrEqual(control.frame.width, control.intrinsicContentSize.width - 1)
        }
        XCTAssertFalse(launcher.tabs.frame.intersects(launcher.manageButton.frame))
        let table = try XCTUnwrap(
            find(AX.launcherTemplates, in: content) as? NSTableView)
        let scroll = try XCTUnwrap(table.enclosingScrollView)
        XCTAssertGreaterThan(table.frame.height, scroll.contentSize.height, "the long list scrolls")

        launcher.apply(state: .starting)
        XCTAssertFalse(launcher.primaryButton.isEnabled)
        XCTAssertFalse(launcher.manageButton.isEnabled)
        launcher.apply(state: .ready)

        let row = try XCTUnwrap(launcher.templates.firstIndex { $0.title == "House" })
        table.selectRowIndexes([row], byExtendingSelection: false)
        XCTAssertTrue(launcher.primaryButton.isEnabled)
        let copy = try await opening { launcher.primaryButton.performClick(nil) }
        XCTAssertEqual(listNames(copy), ["Main"])
        XCTAssertFalse(window.isVisible, "the launcher closed")
    }

    private func find(_ id: String, in view: NSView) -> NSView? {
        if view.accessibilityIdentifier() == id { return view }
        for child in view.subviews { if let hit = find(id, in: child) { return hit } }
        return nil
    }

    func testFlow8ActionsAreOffWithoutAnEngine() {
        let session = EngineSession(transport: WebSocketTransport(), infoProvider: { .failure(.missing) })
        let app = AppController(session: session, scheduler: ManualScheduler())
        self.app = app
        let delegate = AppDelegate()
        delegate.appController = app
        menuDelegate = delegate
        for action in [
            #selector(AppDelegate.newWorkspaceFromTemplate(_:)), #selector(AppDelegate.manageTemplates(_:)),
            #selector(AppDelegate.saveAsTemplate(_:)),
        ] {
            XCTAssertFalse(delegate.validateMenuItem(NSMenuItem(title: "", action: action, keyEquivalent: "")))
        }
        app.templates.showManage()
        XCTAssertEqual(app.templates.manager?.grid.tiles.count, 1)
        XCTAssertEqual(app.templates.manager?.defaultButton?.isEnabled, false)
    }

    func testFlow9DuringAShow() async throws {
        let app = try await startApp()
        let (wc, _) = try await openShow("Demo")
        let cue = try await go(wc)
        try await saveAsTemplate(wc, "House")
        XCTAssertTrue(running(wc, cue), "saving a template stops nothing")

        templates.showSaveAs(for: wc)
        XCTAssertNotNil(wc.window?.attachedSheet)
        await wc.requestShowMode(true)
        await assertEventually { wc.isShowMode }
        XCTAssertNil(templates.saver, "Show Mode cancels the sheet")
        XCTAssertNil(wc.window?.attachedSheet)
        let delegate = AppDelegate()
        delegate.appController = app
        menuDelegate = delegate
        app.keyWindow = { wc.window }
        XCTAssertFalse(
            delegate.validateMenuItem(
                NSMenuItem(title: "", action: #selector(AppDelegate.saveAsTemplate(_:)), keyEquivalent: "")))
        templates.showNew()
        templates.showManage()
        for window in [templates.chooser?.window, templates.manager?.window] {
            XCTAssertEqual(window?.canBecomeKey, false, "the workspace keeps the keys")
        }

        // The delete question and the rename box could take the keys; in a show neither is given them.
        var typing: [NSWindow] = []
        templates.presentForTyping = { typing.append($0) }
        app.keyWindow = { typing.last ?? wc.window }
        let manager = try manager()
        try click(try await tile("House", in: manager))
        manager.renameButton?.performClick(nil)
        XCTAssertNotNil(templates.renamer)
        manager.deleteButton?.performClick(nil)
        let question = try XCTUnwrap(templates.deleteQuestion).window
        XCTAssertTrue(question.isVisible)
        XCTAssertEqual((question as? NSPanel)?.becomesKeyOnlyIfNeeded, true)
        XCTAssertFalse(question.isKeyWindow)
        XCTAssertTrue(typing.isEmpty)
        let head = wc.store.engineHeads
        try await engine!.advance(frames: 48_000)
        XCTAssertNil(app.handleKeyDown(try key(" ", 49)), "Space is GO")
        await assertEventually("the playhead moves on") { wc.store.engineHeads != head }
        _ = app.handleKeyDown(try key("\r", 36))
        XCTAssertNotNil(templates.deleteQuestion, "Return answers nothing")
        XCTAssertTrue(FileManager.default.fileExists(atPath: file("House").path))
        for _ in 0..<2 {
            _ = app.handleKeyDown(try key("\u{1b}", 53))
        }
        await assertEventually("the panic stops the cue") {
            try? await self.engine!.advance(frames: 48_000)
            return !self.running(wc, cue)
        }
        XCTAssertNotNil(templates.chooser, "Esc is the panic's, not the chooser's")
        XCTAssertNotNil(templates.deleteQuestion)
    }

    private func key(_ text: String, _ code: UInt16) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code))
    }

    /// A panel that could take the keys, and says when it is asked to.
    private final class KeyedPanel: NSPanel {
        var askedForKeys = false
        override func makeKey() { askedForKeys = true }
        override func makeKeyAndOrderFront(_ sender: Any?) { askedForKeys = true }
    }

    func testATemplateWindowOrQuestionIsShownWithoutTheKeysAndTheRenameBoxOnlyOutsideAShow() async throws {
        _ = try await startApp()
        let panel = KeyedPanel(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100), styleMask: [.titled], backing: .buffered,
            defer: false)
        panel.isReleasedWhenClosed = false
        defer { panel.orderOut(nil) }
        templates.present(panel)
        XCTAssertTrue(panel.isVisible)
        XCTAssertFalse(panel.askedForKeys)

        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        var typing: [NSWindow] = []
        templates.presentForTyping = { typing.append($0) }
        let manager = try manager()
        try click(try await tile("House", in: manager))
        manager.renameButton?.performClick(nil)
        XCTAssertTrue(typing.last === templates.renamer?.window, "in Edit Mode the name can be typed at once")
        await wc.requestShowMode(true)
        await assertEventually { wc.isShowMode }
        XCTAssertNil(templates.renamer, "Show Mode takes the box away")
    }

    func testReturnInTheLauncherIsTheTemplateWindowsOverIt() async throws {
        let app = try await startApp()
        let (wc, show) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        let launcher = app.launcher
        app.showLauncher()
        launcher.reload(recents: [show.appendingPathComponent("Demo.openlab")])
        var recents = 0
        launcher.onOpenRecent = { _ in recents += 1 }
        let list = launcher.recentsTable
        XCTAssertEqual(launcher.selectedRow, 0)

        templates.showNew()
        let chooser = try XCTUnwrap(templates.chooser)
        let tile = try await tile("House", in: chooser)
        list.keyDown(with: try key("\r", 36))
        XCTAssertNotNil(templates.chooser, "nothing is picked, so nothing opens")
        try click(tile)
        let copy = try await opening { list.keyDown(with: try! key("\r", 36)) }
        XCTAssertEqual(copy.store.model?.cueCount, wc.store.model?.cueCount)
        XCTAssertNil(copy.store.document?.path)
        await assertEventually { self.templates.chooser == nil }

        let manager = try manager()
        try click(try await self.tile("House", in: manager))
        list.keyDown(with: try key("\r", 36))
        manager.deleteButton?.performClick(nil)
        list.keyDown(with: try key("\r", 36))
        XCTAssertNotNil(templates.deleteQuestion)
        manager.window?.close()
        XCTAssertEqual(recents, 0, "never the workspace selected behind them")
        list.keyDown(with: try key("\r", 36))
        XCTAssertEqual(recents, 1, "with none up, Return is the list's again")
    }

    private static let longName =
        "The Extraordinarily Long Running Regional Touring Production of the Winter Pantomime Season 2026"

    func testALongNameIsCutAndItsMarkIsNot() async throws {
        let app = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, Self.longName)
        try await setDefault(Self.longName)
        let whole = "\(Self.longName) \(loc("template.mark.default"))"
        let tile = try await tile(Self.longName, in: try manager())
        XCTAssertTrue(tile.bounds.contains(tile.markLabel.frame))
        XCTAssertFalse(tile.markLabel.frame.intersects(tile.label.frame))
        XCTAssertLessThanOrEqual(tile.markLabel.attributedStringValue.size().width, tile.markLabel.frame.width)
        XCTAssertEqual(tile.label.maximumNumberOfLines, 2)
        XCTAssertEqual(tile.toolTip, whole)

        let launcher = app.launcher
        app.showLauncher()
        launcher.show(tab: 1)
        await assertEventually { launcher.templates.count == 2 }
        let window = try XCTUnwrap(launcher.window)
        window.setContentSize(LauncherWindowController.leastSize)
        window.contentView?.layoutSubtreeIfNeeded()
        let table = try XCTUnwrap(find(AX.launcherTemplates, in: XCTUnwrap(window.contentView)) as? NSTableView)
        let cell = try XCTUnwrap(table.view(atColumn: 0, row: 1, makeIfNecessary: true) as? NSTableCellView)
        cell.layoutSubtreeIfNeeded()
        let name = try XCTUnwrap(cell.textField)
        let mark = try XCTUnwrap(
            cell.subviews.first { ($0 as? NSTextField)?.stringValue == loc("template.mark.default") })
        XCTAssertGreaterThanOrEqual(mark.frame.width, mark.intrinsicContentSize.width - 0.5)
        XCTAssertLessThanOrEqual(mark.frame.maxX, cell.bounds.maxX)
        XCTAssertLessThan(name.frame.width, name.intrinsicContentSize.width, "the name is what is cut")
        XCTAssertEqual(cell.toolTip, whole)
    }

    func testALongNameInTheSaveSheetStaysOnOneLine() async throws {
        _ = try await startApp()
        let (wc, _) = try await openShow("Demo")
        templates.showSaveAs(for: wc)
        let saver = try XCTUnwrap(templates.saver)
        let content = try XCTUnwrap(saver.window?.contentView)
        type("House", in: saver)
        content.layoutSubtreeIfNeeded()
        let height = saver.nameField.frame.height
        type(Self.longName, in: saver)
        content.layoutSubtreeIfNeeded()
        XCTAssertEqual(saver.nameField.frame.height, height)
        let cell = try XCTUnwrap(saver.nameField.cell)
        XCTAssertLessThanOrEqual(cell.cellSize(forBounds: saver.nameField.bounds).height, height + 0.5)
    }

    func testAnUnreadableFolderIsSaidOnlyWhileItIsUnreadable() async throws {
        _ = try await startApp()
        let (wc, _) = try await openShow("Demo")
        try await saveAsTemplate(wc, "House")
        let manager = try manager()
        _ = try await tile("House", in: manager)
        let files = FileManager.default
        let folder = folder
        try files.setAttributes([.posixPermissions: 0], ofItemAtPath: folder.path)
        defer { try? files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.path) }
        await templates.refresh()
        XCTAssertFalse(manager.messageLabel.isHidden, "it says why the list is empty")
        try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.path)
        await templates.refresh()
        _ = try await tile("House", in: manager)
        XCTAssertTrue(manager.messageLabel.isHidden, manager.messageLabel.stringValue)
    }

    /// What was refused for want of an engine goes when it is back; any other refusal stays.
    func testARefusalForWantOfAnEngineGoesWhenItIsBack() {
        let window = TemplateWindowController(mode: .manage)
        window.say("No engine", untilConnected: true)
        window.show(TemplateListing(), available: false, busy: false)
        XCTAssertFalse(window.messageLabel.isHidden)
        window.show(TemplateListing(), available: true, busy: false)
        XCTAssertTrue(window.messageLabel.isHidden)
        window.say("In use")
        window.show(TemplateListing(), available: true, busy: false)
        XCTAssertEqual(window.messageLabel.stringValue, "In use")

        let box = TemplateRenameController(name: "House")
        box.say("In use")
        box.reconnected()
        XCTAssertFalse(box.messageLabel.isHidden)
        box.say("No engine", untilConnected: true)
        box.reconnected()
        XCTAssertTrue(box.messageLabel.isHidden)
    }

    func testARefusedInspectorEditSaysWhyNoTemplateWasSaved() async throws {
        _ = try await startApp()
        let (wc, _) = try await openShow("Demo")
        let cue = try XCTUnwrap(wc.store.model?.cueLists.first?.cues.first?.id)
        wc.inspector.setSelection([cue])
        wc.inspector.preWaitField.stringValue = "abc"
        wc.inspector.controlTextDidChange(
            Notification(name: NSControl.textDidChangeNotification, object: wc.inspector.preWaitField))
        templates.showSaveAs(for: wc)
        let saver = try XCTUnwrap(templates.saver)
        type("House", in: saver)
        saver.acceptButton?.performClick(nil)
        await assertEventually("the sheet says why") {
            !saver.messageLabel.isHidden && saver.messageLabel.stringValue == loc("template.error.edit")
        }
        XCTAssertNotNil(templates.saver)
        XCTAssertFalse(FileManager.default.fileExists(atPath: file("House").path))
    }
}
