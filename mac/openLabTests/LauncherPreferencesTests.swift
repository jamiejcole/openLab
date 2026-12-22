// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The text of every field on screen under `view` (hidden ones left out).
@MainActor
func launcherTexts(_ view: NSView) -> [String] {
    var out: [String] = []
    func walk(_ v: NSView) {
        if let field = v as? NSTextField, !field.isHidden { out.append(field.stringValue) }
        if let button = v as? NSButton, !button.isHidden, !button.title.isEmpty { out.append(button.title) }
        for sub in v.subviews where !sub.isHidden { walk(sub) }
    }
    walk(view)
    return out
}

/// UI-01, WS-08, NFR-06: the launcher's version and help link, and the application preferences'
/// General tab: how many backups of each workspace this machine keeps, kept by the engine.
@MainActor
final class LauncherPreferencesTests: XCTestCase {
    var engine: TestEngine?

    override func tearDown() async throws { engine?.stop() }

    private func label(_ id: String, in root: NSView?) -> NSView? {
        guard let root else { return nil }
        if root.accessibilityIdentifier() == id { return root }
        for s in root.subviews { if let found = label(id, in: s) { return found } }
        return nil
    }

    /// Checklist: Launcher window → the version (the help link is deferred until the project has a
    /// page to point at).
    func testTheLauncherShowsTheVersion() throws {
        let launcher = LauncherWindowController()
        let version = try XCTUnwrap(label(AX.launcherVersion, in: launcher.window?.contentView) as? NSTextField)
        XCTAssertEqual(version.stringValue, String(format: loc("launcher.version"), LauncherWindowController.version))
        XCTAssertFalse(LauncherWindowController.version.isEmpty)
    }

    private func lines(_ launcher: LauncherWindowController) -> [String] {
        launcherTexts(launcher.window?.contentView ?? NSView())
    }

    /// Checklist: No recent shows (first launch) → the list area shows a short empty-state line, not
    /// a blank gap; the window works in light and dark mode and does not clip at its smallest size.
    /// Flow (#812 L1): with ten recents the list shows every row whole, the last one's lower edge
    /// included (the default inset style padded the rows and cut it off).
    func testTenRecentsAreAllShownWholeInTheList() throws {
        let launcher = LauncherWindowController()
        let window = try XCTUnwrap(launcher.window)
        let names =
            ["Hamlet", "Lear", "frozen", "A Very Long Show Name That Keeps Going", "Macbeth"]
            + (6...10).map { "Show \($0)" }
        launcher.reload(recents: names.map { URL(fileURLWithPath: "/Shows/\($0).openlab") })
        window.setContentSize(LauncherWindowController.defaultSize)
        let content = try XCTUnwrap(window.contentView)
        content.layoutSubtreeIfNeeded()
        let table = launcher.recentsTable
        let scroll = try XCTUnwrap(table.enclosingScrollView)
        XCTAssertEqual(table.numberOfRows, 10)
        // The list is a fixed area that scrolls (A4): scrolled to its end, the last row is whole.
        let clip = scroll.contentView
        clip.scroll(to: NSPoint(x: 0, y: max(0, table.frame.height - clip.bounds.height)))
        scroll.reflectScrolledClipView(clip)
        let last = table.convert(table.rect(ofRow: 9), to: clip)
        XCTAssertLessThanOrEqual(last.maxY, clip.bounds.maxY + 0.5, "the last row ends inside the list")
        XCTAssertGreaterThanOrEqual(last.minY, clip.bounds.minY - 0.5, "and starts inside it")
        XCTAssertEqual(scroll.contentInsets.top, 0, "no padding above the first row")
        XCTAssertEqual(scroll.contentInsets.bottom, 0)
    }

    /// Checklist A4: more recent workspaces than fit → the list scrolls inside an area of one fixed
    /// height; the launcher window keeps its size however many entries there are (it grew with every
    /// entry before).
    func testALongRecentsListScrollsInAFixedAreaAndTheWindowKeepsItsSize() throws {
        let launcher = LauncherWindowController()
        let window = try XCTUnwrap(launcher.window)
        window.setContentSize(LauncherWindowController.leastSize)
        let content = try XCTUnwrap(window.contentView)
        func recents(_ n: Int) -> [URL] { (1...n).map { URL(fileURLWithPath: "/Shows/Show \($0).openlab") } }
        launcher.reload(recents: recents(1))
        content.layoutSubtreeIfNeeded()
        let scroll = try XCTUnwrap(launcher.recentsTable.enclosingScrollView)
        let (frame, area) = (window.frame, scroll.frame)
        launcher.reload(recents: recents(10))
        content.layoutSubtreeIfNeeded()
        XCTAssertEqual(window.frame, frame, "the window does not grow with the list")
        XCTAssertEqual(scroll.frame, area, "the list's area is the same for one entry or ten")
        XCTAssertGreaterThan(
            launcher.recentsTable.frame.height, scroll.contentView.bounds.height, "more rows than the area shows")
        XCTAssertTrue(scroll.hasVerticalScroller, "so it scrolls")
    }

    func testNoRecentShowsShowsAnEmptyStateAndDoesNotClipAtItsSmallestSizeInLightAndDark() throws {
        let launcher = LauncherWindowController()
        let window = try XCTUnwrap(launcher.window)
        launcher.reload(recents: [])
        for name in [NSAppearance.Name.aqua, .darkAqua] {
            window.appearance = NSAppearance(named: name)
            window.setContentSize(LauncherWindowController.leastSize)
            XCTAssertEqual(window.contentLayoutRect.size.width, LauncherWindowController.leastSize.width)
            let content = try XCTUnwrap(window.contentView)
            content.layoutSubtreeIfNeeded()
            let shown = lines(launcher)
            XCTAssertTrue(shown.contains(loc("launcher.recent.none")), "\(name.rawValue): \(shown)")
            XCTAssertTrue(shown.contains(loc("launcher.recent.none.detail")))
            XCTAssertTrue(launcher.recentsTable.enclosingScrollView?.isHidden ?? false, "no empty list drawn")
            for state in [LauncherEngineState.ready, .starting, .failed(loc("launcher.notResponding"))] {
                launcher.apply(state: state)
                launcher.showNotice(
                    String(format: loc("launcher.unreachable"), "A long show name that wraps"),
                    removing: URL(fileURLWithPath: "/x"))
                content.layoutSubtreeIfNeeded()
                try assertInside(content, name: "\(name.rawValue) \(state)")
                launcher.showNotice(nil)
            }
        }
        XCTAssertEqual(window.contentMinSize, LauncherWindowController.leastSize)
    }

    /// New and Open while they cannot be used are dimmed but can be read, in a window of either
    /// appearance whatever the app's own: their text is dark on a light window, light on a dark one.
    func testTheDimmedNewAndOpenCanBeReadInEitherAppearance() throws {
        let launcher = LauncherWindowController()
        launcher.apply(state: .failed(loc("launcher.notResponding")))
        let content = try XCTUnwrap(launcher.window?.contentView)
        for id in [AX.launcherNew, AX.launcherOpen] {
            let button = try XCTUnwrap(label(id, in: content) as? NSButton)
            XCTAssertFalse(button.isEnabled)
            let text = button.attributedTitle
            for (name, dark) in [(NSAppearance.Name.aqua, false), (.darkAqua, true)] {
                let look = try XCTUnwrap(NSAppearance(named: name))
                for at in [0, text.length - 1] {
                    let colour = try XCTUnwrap(
                        text.attribute(.foregroundColor, at: at, effectiveRange: nil) as? NSColor)
                    var white: CGFloat = dark ? 0 : 1
                    look.performAsCurrentDrawingAppearance {
                        white = colour.usingColorSpace(.genericGray)?.whiteComponent ?? white
                    }
                    XCTAssertEqual(white > 0.5, dark, "\(id) in \(name.rawValue): white \(white)")
                }
            }
        }
    }

    /// Every visible control's frame lies inside `root`: nothing is clipped at the window's edge.
    private func assertInside(_ root: NSView, name: String) throws {
        func walk(_ v: NSView) {
            guard !v.isHidden, v !== root, !(v is NSScrollView) else { return }
            let frame = root.convert(v.bounds, from: v)
            if v is NSTextField || v is NSButton || v is NSImageView {
                XCTAssertTrue(
                    root.bounds.insetBy(dx: -0.5, dy: -0.5).contains(frame),
                    "\(name): \(v) at \(frame) leaves \(root.bounds)")
            }
            for sub in v.subviews { walk(sub) }
        }
        walk(root)
    }

    private func preferences(_ engine: TestEngine) async throws -> PreferencesWindowController {
        let suite = "openlab-prefs-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        let prefs = PreferencesWindowController(
            preferences: LaunchPreferences(defaults: defaults), audio: AudioPreferencesModel(client: engine.app))
        prefs.tabs.selectTabViewItem(withIdentifier: "general")
        await prefs.refreshing?.value
        return prefs
    }

    private func commit(_ prefs: PreferencesWindowController, _ text: String) async {
        prefs.autosaveField.stringValue = text
        _ = prefs.autosaveField.target?.perform(prefs.autosaveField.action, with: prefs.autosaveField)
        await prefs.refreshing?.value
    }

    private func engineInterval(_ engine: TestEngine) async -> UInt32? {
        guard case .success(let ok) = await engine.request(.preferences),
            case .preferences(let seconds, _, _)? = ok.data
        else { return nil }
        return seconds
    }

    /// Flow "Autosave interval is an app preference": the General tab shows the interval the engine
    /// has, a number from 5 to 600 typed is kept by it, and one outside is refused with the range
    /// stated and the old value shown again. The interval is not on the workspace's General page.
    func testTheAutosaveIntervalIsShownKeptByTheEngineAndARefusedNumberComesBack() async throws {
        let engine = try await TestEngine.start()
        self.engine = engine
        let prefs = try await preferences(engine)
        XCTAssertEqual(prefs.autosaveField.stringValue, "30")
        XCTAssertTrue(prefs.generalMessage.isHidden)
        await commit(prefs, "5")
        let five = await engineInterval(engine)
        XCTAssertEqual(five, 5)
        XCTAssertEqual(prefs.autosaveField.stringValue, "5")
        for bad in ["4", "601", "many", "2.5", ""] {
            await commit(prefs, bad)
            XCTAssertEqual(
                prefs.generalMessage.stringValue, String(format: loc("prefs.general.autosave.range"), 5, 600), bad)
            XCTAssertFalse(prefs.generalMessage.isHidden)
            XCTAssertEqual(prefs.autosaveField.stringValue, "5", "the field returns to its previous value")
            let kept = await engineInterval(engine)
            XCTAssertEqual(kept, 5, "\(bad) changes nothing")
        }
        await commit(prefs, "600")
        XCTAssertTrue(prefs.generalMessage.isHidden, "a valid entry clears the refusal")
        XCTAssertTrue(prefs.audio?.message == nil)
        XCTAssertTrue(prefs.audioMessage.isHidden)
    }

    /// The interval survives a relaunch, and a settings file from before (with the backup count and
    /// an OSC port the machine used to hold) starts without a word and changes nothing of them.
    func testTheAutosaveIntervalSurvivesARelaunchAndOldMachineSettingsAreIgnored() async throws {
        let seed = Data(#"{"settings_version": 1, "backup_keep": 4, "osc_port": 53100}"#.utf8)
        let engine = try await TestEngine.start(settings: seed)
        self.engine = engine
        let prefs = try await preferences(engine)
        XCTAssertEqual(prefs.autosaveField.stringValue, "30", "the old keys do not touch it")
        XCTAssertTrue(prefs.generalMessage.isHidden)
        await commit(prefs, "12")
        let saved = await engine.savedSettings(containing: "\"autosave_interval\": 12")
        let kept = try XCTUnwrap(saved, "the engine wrote the interval to this machine's settings")
        let text = String(decoding: kept, as: UTF8.self)
        XCTAssertFalse(text.contains("backup_keep") || text.contains("osc_port"), "the old keys are dropped: \(text)")
        engine.stop()
        let again = try await TestEngine.start(settings: kept)
        self.engine = again
        let relaunched = try await preferences(again)
        XCTAssertEqual(relaunched.autosaveField.stringValue, "12", "kept across a relaunch")
    }

    private func commitDuplicate(_ prefs: PreferencesWindowController, _ text: String) async {
        prefs.duplicateField.stringValue = text
        _ = prefs.duplicateField.target?.perform(prefs.duplicateField.action, with: prefs.duplicateField)
        await prefs.refreshing?.value
    }

    /// Flow "Debug log level preference": the pop-up offers 0 to 3, starts at 0, and a choice of 2 is kept by
    /// the engine and across a relaunch.
    func testTheLogLevelOffersZeroToThreeStartsAtZeroAndIsKeptAcrossARelaunch() async throws {
        let engine = try await TestEngine.start()
        self.engine = engine
        let prefs = try await preferences(engine)
        XCTAssertEqual(prefs.logLevelPopup.numberOfItems, 4)
        XCTAssertEqual(prefs.logLevelPopup.selectedTag(), 0)
        prefs.logLevelPopup.selectItem(withTag: 2)
        _ = prefs.logLevelPopup.target?.perform(prefs.logLevelPopup.action, with: prefs.logLevelPopup)
        await prefs.refreshing?.value
        let saved = await engine.savedSettings(containing: "\"log_level\": 2")
        let kept = try XCTUnwrap(saved, "the engine wrote the level to this machine's settings")
        engine.stop()
        let again = try await TestEngine.start(settings: kept)
        self.engine = again
        let relaunched = try await preferences(again)
        XCTAssertEqual(relaunched.logLevelPopup.selectedTag(), 2, "kept across a relaunch")
    }

    /// Flow "Duplicate OSC interval preference": the field starts at 100, takes 0 to 1000 and refuses a
    /// value outside with the range stated and the old value back.
    func testTheDuplicateIntervalStartsAtOneHundredTakesZeroToAThousandAndRefusesOthers() async throws {
        let engine = try await TestEngine.start()
        self.engine = engine
        let prefs = try await preferences(engine)
        XCTAssertEqual(prefs.duplicateField.stringValue, "100")
        await commitDuplicate(prefs, "0")
        XCTAssertEqual(prefs.duplicateField.stringValue, "0")
        await commitDuplicate(prefs, "500")
        XCTAssertEqual(prefs.duplicateField.stringValue, "500")
        for bad in ["1001", "-1", "soon", ""] {
            await commitDuplicate(prefs, bad)
            XCTAssertEqual(
                prefs.generalMessage.stringValue, String(format: loc("prefs.general.duplicate.range"), 0, 1000), bad)
            XCTAssertEqual(prefs.duplicateField.stringValue, "500", "the field returns to the value in force")
        }
        guard case .success(let ok) = await engine.request(.preferences),
            case .preferences(_, _, let ms)? = ok.data
        else { return XCTFail("preferences") }
        XCTAssertEqual(ms, 500)
    }

    /// Preferences open at the least size → the General tab's repeated-OSC label reads whole, and every row,
    /// the log level's at the foot included, lies inside the window.
    func testTheGeneralTabShowsEveryLabelWholeAndEveryRowAtTheLeastSize() async throws {
        let engine = try await TestEngine.start()
        self.engine = engine
        let prefs = try await preferences(engine)
        let window = try XCTUnwrap(prefs.window)
        let content = try XCTUnwrap(window.contentView)
        window.setContentSize(window.contentMinSize)
        content.layoutSubtreeIfNeeded()
        let label = prefs.duplicateLabel
        XCTAssertEqual(label.stringValue, loc("prefs.general.duplicate"))
        XCTAssertGreaterThanOrEqual(
            label.frame.width + 0.5, label.intrinsicContentSize.width, "the label is not cut: \(label.frame)")
        for view in [label, prefs.duplicateField, prefs.autosaveField, prefs.launchPopup, prefs.logLevelPopup] {
            let r = content.convert(view.bounds, from: view)
            XCTAssertTrue(content.bounds.contains(r), "\(view) at the least size: \(r) in \(content.bounds)")
        }
    }
}
