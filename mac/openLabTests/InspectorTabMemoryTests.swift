// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The inspector's tab memory (checked in QLab 5): each cue type remembers the tab last
/// chosen on a cue of that type, for the session. The Demo workspace with the Video show's cues added,
/// offline unless a test says the real engine: the tab view and the bar are what is read.
@MainActor
final class InspectorTabMemoryTests: XCTestCase {
    private static let audio1 = TestSnapshots.intro
    private static let audio2 = TestSnapshots.door
    private static let fade = TestSnapshots.fade
    private static let video1: ModelID = "00000000-0000-0000-0000-0000000000a1"
    private static let still: ModelID = "00000000-0000-0000-0000-0000000000a2"
    private var store: WorkspaceStore!
    private var vc: InspectorViewController!
    private var window: NSWindow!
    private var rig: Rig?
    private var workspaceWindow: WorkspaceWindowController?

    override func setUp() async throws {
        var snap = try TestSnapshots.show()
        let video = try TestSnapshots.show("Video")
        let extra = try XCTUnwrap(video["workspace"]?["cue_lists"]?.arrayValue?.first?["cues"]?.arrayValue)
        var ws = try XCTUnwrap(snap["workspace"])
        var lists = try XCTUnwrap(ws["cue_lists"]?.arrayValue)
        var first = lists[0]
        // Absolute paths: with no show folder behind the rig, a relative one has no file to name.
        let placed = extra.map { cue -> JSONValue in
            var cue = cue
            if var kind = cue["kind"], let media = kind["media"]?.stringValue {
                kind.set("media", .string("/nonexistent/" + media))
                cue.set("kind", kind)
            }
            return cue
        }
        first.set("cues", .array((first["cues"]?.arrayValue ?? []) + placed))
        lists[0] = first
        ws.set("cue_lists", .array(lists))
        snap.set("workspace", ws)
        // The probe's answer: the first Video cue's file is a movie, the second's a still.
        func picture(_ id: ModelID, _ type: String) -> JSONValue {
            .object([
                "cue": .string(id.description), "file": .double(4),
                "picture": .object(["type": .string(type), "width": .int(640), "height": .int(360)]),
            ])
        }
        snap.set("media_durations", .array([picture(Self.video1, "movie"), picture(Self.still, "still")]))
        store = try Rig.offline(snap).store
        vc = InspectorViewController(store: store)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = vc.view
    }

    override func tearDown() async throws {
        window?.close()
        workspaceWindow?.close()
        (window, vc, store, rig, workspaceWindow) = (nil, nil, nil, nil, nil)
    }

    private var shown: String? { vc.tabView.selectedTabViewItem?.identifier as? String }
    private var tabs: [String] { vc.tabBar.buttons.map(\.tabID) }

    /// Selects `id`, then clicks tab `tab` on the bar when given; the bar must agree with the tab view.
    private func select(_ id: ModelID, click tab: String? = nil) throws {
        vc.setSelection([id])
        if let tab {
            let button = try XCTUnwrap(vc.tabBar.buttons.first { $0.tabID == tab }, tab)
            button.performClick(nil)
        }
        XCTAssertEqual(vc.tabBar.buttons.filter(\.isChosen).map(\.tabID), [shown ?? ""], "the bar agrees")
    }

    func testTabMemoryAChoiceOnAVideoCueDoesNotCarryToAudioCues() throws {
        try select(Self.audio1)
        XCTAssertEqual(shown, "basics")
        try select(Self.video1, click: "timeLoops")
        try select(Self.audio1)
        XCTAssertEqual(shown, "basics")
    }

    func testTabMemoryEachTypeKeepsItsOwnLevelsAndGeometry() throws {
        try select(Self.audio1, click: "levels")
        try select(Self.video1, click: "geometry")
        try select(Self.audio1)
        XCTAssertEqual(shown, "levels")
        try select(Self.video1)
        XCTAssertEqual(shown, "geometry")
    }

    func testTabMemoryAnotherCueOfTheTypeOpensOnTheChoice() throws {
        try select(Self.audio1, click: "timeLoops")
        try select(Self.audio2)
        XCTAssertEqual(shown, "timeLoops")
        try select(Self.audio2, click: "io")
        try select(Self.audio1)
        XCTAssertEqual(shown, "io")
    }

    func testTabMemoryAFadeKeepsItsOwnCurve() throws {
        try select(Self.audio1, click: "timeLoops")
        try select(Self.fade, click: "curve")
        try select(Self.audio1)
        XCTAssertEqual(shown, "timeLoops")
        try select(Self.fade)
        XCTAssertEqual(shown, "curve")
    }

    /// The Demo show with the Video show's stages and cues after its own, on the real engine.
    private func openDemoWithVideo() async throws -> Rig {
        try await Rig.open(
            "Demo",
            edit: { folder in
                let source = try XCTUnwrap(TestEngine.testShows).appendingPathComponent("Video/Video.openlab")
                let video = try XCTUnwrap(JSONValue.parse(try String(contentsOf: source, encoding: .utf8)))
                let vws = try XCTUnwrap(video["workspace"])
                try editShow(folder.appendingPathComponent("Demo.openlab")) { ws in
                    for key in ["stages", "routes"] { if let v = vws[key] { ws.set(key, v) } }
                    guard var list = ws["cue_lists"]?.arrayValue?.first else { return }
                    list.set(
                        "cues",
                        .array(
                            (list["cues"]?.arrayValue ?? [])
                                + (vws["cue_lists"]?.arrayValue?.first?["cues"]?.arrayValue ?? [])))
                    ws.set("cue_lists", .array([list]))
                }
            })
    }

    /// The 7-step case that first failed, on the real engine: the Demo show with the Video show's stages and cues.
    func testTabMemoryTheOriginalFailingCase() async throws {
        let opened = try await openDemoWithVideo()
        rig = opened
        store = opened.store
        vc = InspectorViewController(store: store)
        window.contentView = vc.view
        try select(Self.audio1)
        try select(Self.video1)
        XCTAssertEqual(shown, "basics")
        try select(Self.video1, click: "geometry")
        try select(Self.audio1)
        XCTAssertEqual(shown, "basics")
        try select(Self.video1)
        XCTAssertEqual(shown, "geometry")
        try select(Self.audio1, click: "levels")
        try select(Self.video1)
        XCTAssertEqual(shown, "geometry")
    }

    /// The arrow keys through cues of every kind in the workspace window, on the real engine: each cue
    /// shows its own tabs in order, on the tab its type last had (the first when none), the bar agrees,
    /// and only that tab's view is on show, also after the tab list changed under the shown tab.
    func testTheArrowKeysThroughEveryKindShowEachCuesTabsOnItsTypesChoice() async throws {
        let opened = try await openDemoWithVideo()
        rig = opened
        let wc = WorkspaceWindowController(store: opened.store)
        workspaceWindow = wc
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        let outline = wc.cueList.outlineView
        outline.expandItem(nil, expandChildren: true)
        wc.cueList.selectAsUser([Self.audio1])
        XCTAssertTrue(window.makeFirstResponder(outline))
        let inspector = wc.inspector
        let group: ModelID = "00000000-0000-0000-0000-000000000020"
        let rain: ModelID = "00000000-0000-0000-0000-000000000022"
        let radio: ModelID = "00000000-0000-0000-0000-000000000023"
        // How often a tab's view entered the window since the last check: a step shows its tab once
        // (a view swap, a layout and a new key loop each time), never every tab on the way.
        let tabViews = Set(inspector.tabItems.values.compactMap { $0.view.map(ObjectIdentifier.init) })
        let entries = ViewEntries(counting: tabViews)
        defer { entries.restore() }
        func key(_ code: UInt16, _ scalar: Int) throws {
            let chars = String(try XCTUnwrap(UnicodeScalar(scalar)))
            window.sendEvent(
                try XCTUnwrap(
                    NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: [.numericPad, .function], timestamp: 0,
                        windowNumber: window.windowNumber, context: nil, characters: chars,
                        charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)))
        }
        func down() throws { try key(125, NSDownArrowFunctionKey) }
        func up() throws { try key(126, NSUpArrowFunctionKey) }
        func click(_ tab: String) throws {
            try XCTUnwrap(inspector.tabBar.buttons.first { $0.tabID == tab }, tab).performClick(nil)
            _ = entries.take()  // the user's own tab choice shows that tab: not counted against the step
        }
        func check(_ id: ModelID, shows tab: String, line: UInt = #line) throws {
            XCTAssertLessThanOrEqual(entries.take(), 1, "a tab's view entered the window more than once", line: line)
            XCTAssertEqual(wc.cueList.selectedIDs(), [id], "the highlight", line: line)
            let model = try XCTUnwrap(opened.store.model)
            let cue = try XCTUnwrap(model.cue(id))
            let wanted = InspectorTabs.ids(for: cue, model: model, media: opened.store.mediaDurations)
            XCTAssertEqual(
                inspector.tabView.tabViewItems.compactMap { $0.identifier as? String }, wanted, "the cue's tabs",
                line: line)
            XCTAssertEqual(inspector.tabBar.buttons.map(\.tabID), wanted, "the bar's tabs", line: line)
            XCTAssertEqual(inspector.tabView.selectedTabViewItem?.identifier as? String, tab, line: line)
            XCTAssertEqual(inspector.tabBar.buttons.filter(\.isChosen).map(\.tabID), [tab], line: line)
            XCTAssertEqual(
                inspector.tabItems.filter { $0.value.view?.window != nil && $0.value.view?.isHidden == false }.map(
                    \.key),
                [tab], "only the shown tab's view is on show", line: line)
        }
        try check(Self.audio1, shows: "basics")
        try click("levels")
        try check(Self.audio1, shows: "levels")
        try down()
        try check(Self.fade, shows: "basics")
        try click("curve")
        try down()
        try check(group, shows: "basics")
        try click("mode")
        try down()
        try check(Self.audio2, shows: "levels")
        try down()
        try check(rain, shows: "levels")
        try down()
        try check(radio, shows: "levels")
        try down()
        try check(Self.video1, shows: "basics")
        try click("geometry")
        try down()
        try check(Self.still, shows: "geometry")
        try up()
        try check(Self.video1, shows: "geometry")
        try up()
        try check(radio, shows: "levels")
        for _ in 0..<3 { try up() }
        try check(group, shows: "mode")
        try up()
        try check(Self.fade, shows: "curve")
        try up()
        try check(Self.audio1, shows: "levels")
        // Back and forth between two kinds: each page waits hidden in the window and is not put in it again.
        for _ in 0..<3 {
            try down()
            try up()
        }
        XCTAssertEqual(entries.take(), 0, "no page entered the window")
        try check(Self.audio1, shows: "levels")
    }

    // MARK: A page left and shown again

    /// What of `vc`'s page is on show: every view's kind, place, text and state, then the way Tab goes round.
    private func onShow(_ vc: InspectorViewController) throws -> [String] {
        let window = try XCTUnwrap(vc.view.window)
        window.layoutIfNeeded()
        let page = try XCTUnwrap(vc.tabView.selectedTabViewItem?.view)
        var lines: [String] = []
        func visit(_ view: NSView, _ depth: Int) {
            guard !view.isHidden else { return }
            var line = "\(depth) \(type(of: view)) \(view.accessibilityIdentifier())"
            // What draws is compared where it stands on the page; a stack view's own edges are not seen.
            if !(view is NSStackView) { line += " \(view.convert(view.bounds, to: page).integral)" }
            if let control = view as? NSControl { line += " on=\(control.isEnabled)" }
            if let field = view as? NSTextField {
                line += " '\(field.stringValue)' hint='\(field.placeholderString ?? "")' \(field.textColor!)"
            }
            if let button = view as? NSButton { line += " state=\(button.state.rawValue) \(button.title)" }
            if let popup = view as? NSPopUpButton { line += " \(popup.itemTitles) \(popup.indexOfSelectedItem)" }
            if let text = view as? NSTextView { line += " '\(text.string)'" }
            if let clip = view as? NSClipView { line += " at \(clip.bounds.origin)" }
            line += " tip='\(view.toolTip ?? "")' label='\(view.accessibilityLabel() ?? "")'"
            lines.append(line)
            for sub in view.subviews { visit(sub, depth + 1) }
        }
        visit(page, 0)
        var seen: Set<ObjectIdentifier> = []
        var next = vc.tabView.nextValidKeyView
        while let view = next, seen.insert(ObjectIdentifier(view)).inserted {
            lines.append("tab \(type(of: view)) \(view.accessibilityIdentifier())")
            next = view.nextValidKeyView
        }
        return lines
    }

    /// A walk through every tab of every kind, forwards and back, with several cues, none and a window made smaller
    /// and larger on the way: a page that waited hidden shows what the same page taken out of the window and put
    /// back shows, and Tab goes round it the same way, never into a hidden page.
    func testAPageThatWaitedHiddenIsAsOneTakenOutAndPutBack() throws {
        let plain = InspectorViewController(store: store)
        let other = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        other.isReleasedWhenClosed = false
        defer { other.close() }
        other.contentView = plain.view
        plain.tabView.kept = 0
        var checked = 0
        var waited = 0
        func compare(_ what: String) throws {
            let (now, before) = (try onShow(vc), try onShow(plain))
            let differences = zip(now, before).filter { $0 != $1 }.prefix(4)
            XCTAssertTrue(
                now == before, "\(what): \(now.count) and \(before.count) lines, \(Array(differences))")
            checked += 1
            waited = max(waited, vc.tabView.hiddenPages.count)
            XCTAssertTrue(plain.tabView.hiddenPages.isEmpty)
        }
        func walk(_ ids: [ModelID]) throws {
            for id in ids {
                for inspector in [vc!, plain] { inspector.setSelection([id]) }
                try compare("\(id) as selected")
                for tab in tabs {
                    for inspector in [vc!, plain] {
                        try XCTUnwrap(inspector.tabBar.buttons.first { $0.tabID == tab }, tab).performClick(nil)
                    }
                    try compare("\(id) \(tab)")
                }
            }
        }
        let ids = [Self.audio1, Self.fade, TestSnapshots.group, Self.video1, Self.still, Self.audio2]
        try walk(ids)
        for inspector in [vc!, plain] { inspector.setSelection(ids) }
        try compare("several cues")
        for window in [window!, other] { window.setContentSize(NSSize(width: 800, height: 260)) }
        for inspector in [vc!, plain] { inspector.setSelection([]) }
        try walk([Self.fade, Self.audio2])
        for window in [window!, other] { window.setContentSize(NSSize(width: 900, height: 300)) }
        try walk(ids.reversed())
        XCTAssertEqual(waited, 2, "pages did wait hidden")
        XCTAssertGreaterThan(checked, 60)
    }

    /// A page shown for the first time fills the tab, as one shown again does: left with no frame of its own it
    /// was as large as its contents asked, with widths the layout engine settled either way.
    func testAPageShownFirstFillsTheTab() throws {
        for id in [Self.audio1, TestSnapshots.group, Self.fade] {
            try select(id)
            for tab in tabs {
                try select(id, click: tab)
                window.layoutIfNeeded()
                let page = try XCTUnwrap(vc.tabView.selectedTabViewItem?.view)
                XCTAssertEqual(page.frame, vc.tabView.contentRect, "\(id) \(tab)")
                XCTAssertFalse(page.hasAmbiguousLayout, "\(id) \(tab)")
            }
        }
    }

    // MARK: The Geometry thumbnail's read

    /// With Geometry hidden no file is read; choosing the tab starts the read, and choosing another
    /// Video cue cancels the one for the cue no longer shown (its result is never drawn).
    func testTheGeometryPictureIsReadOnlyWhileTheTabIsShownAndAStaleReadIsCancelled() throws {
        try select(Self.video1)
        XCTAssertNil(vc.mediaFrameTask, "Geometry is not shown: nothing is read")
        XCTAssertNil(vc.geometry.shownMedia)
        try select(Self.video1, click: "geometry")
        let first = try XCTUnwrap(vc.mediaFrameTask, "the tab brings the read")
        try select(Self.still)
        XCTAssertTrue(first.isCancelled, "the read for the cue no longer shown is cancelled")
        XCTAssertNotNil(vc.mediaFrameTask)
        try select(Self.audio1)
        XCTAssertNil(vc.mediaFrameTask, "no Video cue shown: no read stands")
    }

    /// A volume the engine says is not answering is not opened for a picture.
    func testTheGeometryPictureIsNotReadFromAStalledVolume() throws {
        XCTAssertEqual(
            store.receive(
                try ServerMessage.decode(
                    #"{"type":"warnings","warnings":[{"type":"notice","code":"media_volume_not_responding","message":"volume does not answer"}]}"#
                )), .applied)
        try select(Self.video1, click: "geometry")
        XCTAssertNil(vc.mediaFrameTask)
    }

    /// An Image cue is a Video cue to the memory: a tab chosen on a movie shows on a still and back.
    func testTabMemoryAnImageCueSharesTheVideoTypesChoice() throws {
        try select(Self.video1, click: "timeLoops")
        try select(Self.still)
        XCTAssertEqual(shown, "timeLoops", "the still has the Timing & Loops tab too")
        try select(Self.still, click: "geometry")
        try select(Self.video1)
        XCTAssertEqual(shown, "geometry")
    }

    /// T2: a still has the Timing & Loops tab, as a movie has, and
    /// its fade-in and fade-out fields.
    func testImageCueHasTheTimingAndLoopsTabWithItsFadeFields() throws {
        vc.setSelection([Self.still])
        XCTAssertTrue(tabs.contains("timeLoops"))
        XCTAssertTrue(tabs.contains("geometry"))
        let panel = vc.timeLoops
        XCTAssertFalse(panel.fadeInField.isHidden)
        XCTAssertFalse(panel.fadeOutField.isHidden)
        XCTAssertTrue(panel.fadeInField.isEnabled)
        vc.setSelection([Self.video1])
        XCTAssertTrue(tabs.contains("timeLoops"))
        XCTAssertTrue(panel.fadeInField.isHiddenOrHasHiddenAncestor, "a movie's fades are on its timeline")
    }
}

/// Counts `viewDidMoveToWindow` with a window for the views named, by wrapping NSView's for the test.
@MainActor
private final class ViewEntries {
    private final class Box { var n = 0 }
    private let box = Box()
    private let method: Method
    private let original: IMP

    init(counting views: Set<ObjectIdentifier>) {
        let selector = #selector(NSView.viewDidMoveToWindow)
        method = class_getInstanceMethod(NSView.self, selector)!
        let original = method_getImplementation(method)
        self.original = original
        let box = box
        let block: @convention(block) (NSView) -> Void = { view in
            if view.window != nil, views.contains(ObjectIdentifier(view)) { box.n += 1 }
            typealias Call = @convention(c) (NSView, Selector) -> Void
            unsafeBitCast(original, to: Call.self)(view, selector)
        }
        method_setImplementation(method, imp_implementationWithBlock(block))
    }

    /// The count since the last call.
    func take() -> Int {
        defer { box.n = 0 }
        return box.n
    }

    func restore() { method_setImplementation(method, original) }
}
