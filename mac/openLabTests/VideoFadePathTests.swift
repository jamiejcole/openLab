// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// A Fade cue's Path mode on its Geometry tab (VID-05; QLab 5 manual pp. 242-247), each flow of #870's
/// checklist on the real engine with a stage host on a virtual display: the operator's action on the
/// canvas, the tool strip, the settings and the pop-ups, then what the inspector shows, what the
/// Fade stores and where the stage shows the target (the test card's place read back from the stage
/// host on a grid of probes).
extension VideoCueTests {
    var pathPanel: FadePathPanel { wc.inspector.fadeGeometry.path }
    var canvas: FadePathCanvas { pathPanel.canvas }

    // MARK: Doing what the operator does

    /// A Fade on `target` with its Geometry tab in Path mode.
    func pathFade(on target: ModelID = VideoCueTests.still, seconds: Double = 4) async throws -> ModelID {
        let id = try await fade(on: target, seconds: seconds)
        fg.modeSwitch.selectedSegment = 1
        fire(fg.modeSwitch)
        await soon("Path chosen") { self.pathModel(id).on }
        wc.window?.layoutIfNeeded()
        return id
    }

    func pathModel(_ id: ModelID) -> FadePathModel { FadePathModel(kind: kind(id)) }
    func pathPoints(_ id: ModelID) -> [CGPoint] { pathModel(id).points }

    /// Parts of a Fade's `path` set as the engine takes them (a setup, not the operator's edit).
    func setPath(_ id: ModelID, _ parts: [String: JSONValue]) async {
        guard case .success = await store.send(command: .setProperty(id, .kindFields(["path": .object(parts)]))) else {
            return XCTFail("the engine refused the path \(parts)")
        }
        await soon("the path is shown") { self.pathPanel.path.points.count == self.pathPoints(id).count }
    }

    func setPath(_ id: ModelID, points: [CGPoint], _ more: [String: JSONValue] = [:]) async {
        var parts = more
        parts["points"] = FadePathModel.pointsJSON(points)
        await setPath(id, parts)
    }

    /// `id` made a custom Video cue at `at`, its picture `width` stage pixels wide (a test still is
    /// small), so its place on the stage reads back.
    @discardableResult
    func makeCustom(_ id: ModelID = VideoCueTests.still, at: CGPoint = .zero, width: Double = 240) async -> Double {
        let natural = Double(store.mediaDurations[id]?.picture?.width ?? 64)
        let scale = width / max(natural, 1)
        let kind: [String: JSONValue] = [
            "fill_stage": .bool(false), "translation": VideoGeometry.pairJSON(at),
            "scale": VideoGeometry.pairJSON(CGPoint(x: scale, y: scale)), "scale_locked": .bool(true),
        ]
        guard case .success = await store.send(command: .setProperty(id, .kindFields(kind))) else {
            XCTFail("the engine refused the custom geometry")
            return scale
        }
        return scale
    }

    /// The colours at stage pixels `points` (from its top left), in the host's 64-point probes.
    func lit(_ points: [CGPoint]) async -> [(CGPoint, Bool)] {
        var out: [(CGPoint, Bool)] = []
        for start in stride(from: 0, to: points.count, by: 64) {
            let chunk = Array(points[start..<min(start + 64, points.count)])
            let seen = await colours(Self.stage, chunk.map { [Double($0.x) / 1920, Double($0.y) / 1080] })
            for (p, c) in zip(chunk, seen) { out.append((p, c.count >= 3 && Int(c[0]) + Int(c[1]) + Int(c[2]) > 60)) }
        }
        return out
    }

    /// Where the target's picture is, from the stage's centre (y up): the middle of what the stage
    /// shows lit, found with a coarse grid of probes then a finer one round it; nil if nothing shows.
    func whereIsIt() async -> CGPoint? {
        func middle(_ points: [CGPoint]) async -> CGPoint? {
            let hits = await lit(points).filter(\.1).map(\.0)
            guard !hits.isEmpty else { return nil }
            return CGPoint(
                x: hits.map(\.x).reduce(0, +) / Double(hits.count), y: hits.map(\.y).reduce(0, +) / Double(hits.count))
        }
        var coarse: [CGPoint] = []
        for j in 0..<14 { for i in 0..<24 { coarse.append(CGPoint(x: 40 + Double(i) * 80, y: 40 + Double(j) * 80)) } }
        guard let rough = await middle(coarse) else { return nil }
        var fine: [CGPoint] = []
        for j in -10...10 {
            for i in -10...10 { fine.append(CGPoint(x: rough.x + Double(i) * 12, y: rough.y + Double(j) * 12)) }
        }
        let near = fine.filter { (0..<1920).contains($0.x) && (0..<1080).contains($0.y) }
        guard let found = await middle(near) else { return CGPoint(x: rough.x - 960, y: 540 - rough.y) }
        return CGPoint(x: found.x - 960, y: 540 - found.y)
    }

    /// How many probes of a grid round `p` find the picture: its size on the stage, roughly.
    func litCount(near p: CGPoint) async -> Int {
        var points: [CGPoint] = []
        for j in -10...10 {
            for i in -10...10 { points.append(CGPoint(x: 960 + p.x + Double(i) * 20, y: 540 - p.y + Double(j) * 20)) }
        }
        return await lit(points.filter { (0..<1920).contains($0.x) && (0..<1080).contains($0.y) }).filter(\.1).count
    }

    /// A mouse event on the canvas at the path value `value`.
    func canvasEvent(
        _ type: NSEvent.EventType, _ value: CGPoint, flags: NSEvent.ModifierFlags = [], clicks: Int = 1
    ) -> NSEvent {
        let location = canvas.convert(canvas.viewPoint(value), to: nil)
        return NSEvent.mouseEvent(
            with: type, location: location, modifierFlags: flags, timestamp: 0,
            windowNumber: wc.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: clicks, pressure: 1)!
    }

    func clickCanvas(_ value: CGPoint, flags: NSEvent.ModifierFlags = [], clicks: Int = 1) {
        canvas.mouseDown(with: canvasEvent(.leftMouseDown, value, flags: flags, clicks: clicks))
        canvas.mouseUp(with: canvasEvent(.leftMouseUp, value, flags: flags, clicks: clicks))
    }

    func dragCanvas(from: CGPoint, to: CGPoint, via: [CGPoint] = [], flags: NSEvent.ModifierFlags = []) {
        canvas.mouseDown(with: canvasEvent(.leftMouseDown, from, flags: flags))
        for p in via + [to] { canvas.mouseDragged(with: canvasEvent(.leftMouseDragged, p, flags: flags)) }
        canvas.mouseUp(with: canvasEvent(.leftMouseUp, to, flags: flags))
    }

    func chooseTool(_ tool: PathTool) {
        pathPanel.toolButtons[tool.rawValue].performClick(nil)
    }

    func expectPoints(
        _ id: ModelID, _ want: [CGPoint], _ what: String = "", accuracy: Double = 0.11, line: UInt = #line
    ) async {
        await soon("the path holds \(want) (\(what))", line: line) {
            let got = self.pathPoints(id)
            return got.count == want.count && zip(got, want).allSatisfy { hypot($0.x - $1.x, $0.y - $1.y) <= accuracy }
        }
    }

    func expectPlace(
        _ want: CGPoint, within tolerance: Double = 30, _ what: String, line: UInt = #line
    ) async throws {
        let got = await whereIsIt()
        guard let got else {
            let centre = await colours(Self.stage, [[0.5, 0.5]])
            let pic = String(describing: store.mediaDurations[Self.still]?.picture)
            return XCTFail(
                "\(what): the picture is not on the stage (centre \(centre), \(pic), \(String(describing: kind(Self.still))))",
                line: line)
        }
        XCTAssertEqual(got.x, want.x, accuracy: tolerance, "\(what): x", line: line)
        XCTAssertEqual(got.y, want.y, accuracy: tolerance, "\(what): y", line: line)
    }

    /// A three-point path: along 600 to the right, then 500 down (1100 long).
    static let corner = [CGPoint(x: 0, y: 0), CGPoint(x: 600, y: 0), CGPoint(x: 600, y: -500)]

    // MARK: Curve/Path switch

    /// A Fade to a Video cue in Curve → Path: the Curve and Levels tabs go off, the canvas with its tools
    /// and the settings come up, the left column keeps its foot and gains the Parameters pop-up; Curve:
    /// everything is back with its values as they were.
    func testCurvePathSwitch() async throws {
        try await openVideoShow()
        let id = try await fade(on: Self.still, seconds: 2)
        tick(fg.opacityCheck)
        try typeInto(fg.opacityField, "40")
        await soon { self.fadeGeometry(id).fadeOpacity && self.fadeGeometry(id).opacity == 0.4 }
        XCTAssertTrue(pathPanel.view.isHidden, "Curve: no canvas")
        XCTAssertFalse(fg.opacityField.isHidden)
        fg.modeSwitch.selectedSegment = 1
        fire(fg.modeSwitch)
        await soon("Path") { self.pathModel(id).on }
        wc.window?.layoutIfNeeded()
        XCTAssertFalse(pathPanel.view.isHidden)
        XCTAssertTrue(fg.opacityField.isHidden || fg.opacityField.isHiddenOrHasHiddenAncestor, "the Curve rows are off")
        XCTAssertFalse(pathPanel.parametersPopup.isHiddenOrHasHiddenAncestor)
        XCTAssertFalse(fg.stopCheck.isHiddenOrHasHiddenAncestor, "the foot stays")
        XCTAssertFalse(fg.modePopup.isHiddenOrHasHiddenAncestor)
        XCTAssertFalse(fg.previewButton.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(fg.modeSwitch.selectedSegment, 1)
        XCTAssertEqual(wc.inspector.tabBar.buttons.first { $0.tabID == "curve" }?.isEnabled, false, "Curve is off")
        for tab in ["basics", "triggers", "fadeGeometry"] {
            XCTAssertEqual(wc.inspector.tabBar.buttons.first { $0.tabID == tab }?.isEnabled, true, "\(tab) stays")
        }
        XCTAssertGreaterThan(canvas.bounds.width, 200)
        XCTAssertEqual(pathPanel.toolButtons.count, 3)
        XCTAssertFalse(pathPanel.widthField.isHiddenOrHasHiddenAncestor)

        fg.modeSwitch.selectedSegment = 0
        fire(fg.modeSwitch)
        await soon("Curve again") { !self.pathModel(id).on }
        XCTAssertTrue(pathPanel.view.isHidden)
        XCTAssertFalse(fg.opacityField.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(fg.opacityField.stringValue, "40", "the value as it was")
        XCTAssertEqual(fg.opacityCheck.state, .on)
        XCTAssertEqual(wc.inspector.tabBar.buttons.first { $0.tabID == "curve" }?.isEnabled, true)
    }

    /// The tools, the turn and flip buttons and help stand in a column at the canvas's left, and
    /// the box is fitted to the room beside them: at the tab's width and at the least window none
    /// covers the box, its corner labels or the axes. They are drawn as on dark (the canvas is
    /// black in either appearance), so help shows in light too.
    func testThePathToolsStandBesideTheBoxAtEverySize() async throws {
        try await openVideoShow()
        _ = try await pathFade()
        let window = try XCTUnwrap(wc.window)
        let wide = window.frame.size
        XCTAssertEqual(canvas.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]), .darkAqua)
        for size in [wide, NSSize(width: 800, height: 500)] {
            window.setContentSize(size)
            window.layoutIfNeeded()
            let room = canvas.drawingRoom
            let (w, h) = (CGFloat(canvas.model.width), CGFloat(canvas.model.height))
            let box = CGRect(
                origin: canvas.viewPoint(CGPoint(x: -w / 2, y: h / 2)),
                size: .zero
            ).union(CGRect(origin: canvas.viewPoint(CGPoint(x: w / 2, y: -h / 2)), size: .zero))
            XCTAssertTrue(room.insetBy(dx: -0.5, dy: -0.5).contains(box), "the box in the room at \(size)")
            let tools: [NSView] =
                pathPanel.toolButtons + [
                    pathPanel.flipVerticalButton, pathPanel.flipHorizontalButton, pathPanel.turnButton,
                    pathPanel.reverseButton, pathPanel.helpButton,
                ]
            for t in tools {
                let f = t.convert(t.bounds, to: canvas)
                XCTAssertTrue(
                    canvas.bounds.insetBy(dx: -0.5, dy: -0.5).contains(f),
                    "\(t.accessibilityIdentifier()) on the canvas")
                XCTAssertLessThanOrEqual(f.maxX, room.minX + 0.5, "\(t.accessibilityIdentifier()) beside the box")
                XCTAssertLessThan(f.maxX, box.minX, "\(t.accessibilityIdentifier()) clear of the box")
            }
        }
        window.setContentSize(wide)
    }

    /// The origin pop-up stands above the box, clear of its corner label, and a point's coordinate
    /// label stays inside the canvas whatever its edge, at the tab's width and at the least window.
    func testTheOriginPopupClearsTheBoxAndPointLabelsStayOnTheCanvas() async throws {
        try await openVideoShow()
        _ = try await pathFade()
        let window = try XCTUnwrap(wc.window)
        let wide = window.frame.size
        for size in [wide, NSSize(width: 800, height: 500)] {
            window.setContentSize(size)
            window.layoutIfNeeded()
            let (w, h) = (CGFloat(canvas.model.width), CGFloat(canvas.model.height))
            let a = canvas.viewPoint(CGPoint(x: -w / 2, y: h / 2))
            let b = canvas.viewPoint(CGPoint(x: w / 2, y: -h / 2))
            let box = CGRect(x: a.x, y: a.y, width: b.x - a.x, height: b.y - a.y)
            let popup = pathPanel.originPopup.convert(pathPanel.originPopup.bounds, to: canvas)
            XCTAssertTrue(canvas.bounds.contains(popup), "the pop-up is on the canvas at \(size)")
            XCTAssertFalse(popup.intersects(box), "the pop-up clears the box and its labels at \(size)")
            let bounds = canvas.bounds
            for anchor in [
                CGPoint(x: bounds.maxX - 3, y: bounds.midY), CGPoint(x: bounds.maxX - 40, y: bounds.maxY - 2),
                CGPoint(x: bounds.minX + 45, y: bounds.minY + 1),
            ] {
                let (_, frame) = canvas.readout(CGPoint(x: 1097.8, y: -364.0), at: anchor, dx: 12, dy: -6)
                XCTAssertTrue(bounds.contains(frame), "the label at \(anchor) is on the canvas at \(size): \(frame)")
            }
        }
        window.setContentSize(wide)
    }

    /// The inspector dragged to its least height in Path mode: the canvas does not hold it open, and
    /// the tools stay inside the canvas.
    func testThePathCanvasDoesNotHoldTheInspectorOpen() async throws {
        try await openVideoShow()
        _ = try await pathFade()
        let window = try XCTUnwrap(wc.window)
        let wide = window.frame
        window.setFrame(NSRect(x: wide.minX, y: wide.minY, width: wide.width, height: 500), display: true)
        wc.inspectorHeightConstraint?.constant = WorkspaceWindowController.minInspectorHeight
        window.layoutIfNeeded()
        XCTAssertEqual(
            wc.inspector.view.frame.height, WorkspaceWindowController.minInspectorHeight, accuracy: 0.5)
        let tools: [NSView] =
            pathPanel.toolButtons + [
                pathPanel.flipVerticalButton, pathPanel.flipHorizontalButton, pathPanel.turnButton,
                pathPanel.reverseButton, pathPanel.helpButton,
            ]
        // The tool column is a scroll view inside the canvas, so what it cannot show is clipped, not drawn out.
        let column = try XCTUnwrap(canvas.subviews.compactMap { $0 as? NSScrollView }.first)
        XCTAssertTrue(canvas.bounds.insetBy(dx: -0.5, dy: -0.5).contains(column.frame), "the tool column on the canvas")
        let document = try XCTUnwrap(column.documentView)
        XCTAssertGreaterThan(document.frame.height, column.contentView.bounds.height, "the column scrolls")
        for t in tools { XCTAssertTrue(t.isDescendant(of: document), "\(t.accessibilityIdentifier()) in the column") }
        // The settings beside it scroll too: their buttons keep under the boxes.
        let settings = pathPanel.zoomInButton.convert(pathPanel.zoomInButton.bounds, to: pathPanel.view)
        let boxes = pathPanel.loopCheck.convert(pathPanel.loopCheck.bounds, to: pathPanel.view)
        XCTAssertGreaterThan(settings.minY, boxes.maxY, "the zoom buttons are clear of the boxes")
        window.setFrame(wide, display: true)
    }

    /// The direction arrows of a path far past the canvas (a point at the largest value, zoomed
    /// in): only the part in view is walked, and never more than the most arrows a redraw draws.
    func testArrowsAlongAHugePathAreBoundedToWhatIsInView() {
        let view = CGRect(x: 0, y: 0, width: 400, height: 300)
        let far: [CGPoint] = [CGPoint(x: -1.6e8, y: 150), CGPoint(x: 1.6e8, y: 150)]
        let straight = FadePathCanvas.chevronPlaces(far, smooth: false, in: view)
        XCTAssertFalse(straight.isEmpty, "the part in view has arrows")
        XCTAssertLessThanOrEqual(straight.count, 10, "about one an 80 points of what is in view")
        for (a, b, f) in straight {
            let x = a.x + (b.x - a.x) * f
            XCTAssertTrue((-11...411).contains(x), "an arrow in view: \(x)")
        }
        let zigzag = (0..<2000).map { CGPoint(x: CGFloat($0 % 2) * 400, y: CGFloat($0) * 0.15) }
        XCTAssertEqual(
            FadePathCanvas.chevronPlaces(zigzag, smooth: true, in: view).count, FadePathCanvas.maxChevrons,
            "never more than the most")
        // A path on screen keeps its arrows as before.
        let short = [CGPoint(x: 0, y: 0), CGPoint(x: 160, y: 0)]
        XCTAssertEqual(FadePathCanvas.chevronPlaces(short, smooth: false, in: view).map(\.2), [0.25, 0.75])
    }

    // MARK: Default path

    /// A new Fade's path is empty (QLab 5: no points at first): the Fade is broken until it has two, the
    /// merge box shows no value, the target's place is marked at where it is, the picture itself is not
    /// drawn; with no target nothing is marked.
    func testDefaultPath() async throws {
        try await openVideoShow()
        await makeCustom(at: CGPoint(x: 200, y: -100))
        let id = try await pathFade()
        XCTAssertEqual(pathPoints(id), [])
        XCTAssertEqual(canvas.points, [])
        XCTAssertEqual(pathPanel.mergeField.stringValue, loc("inspector.fadePath.merge.none"))
        XCTAssertEqual(pathPanel.widthField.stringValue, "1920")
        XCTAssertEqual(pathPanel.heightField.stringValue, "1080")
        await soon("broken with no path") { !(self.store.problems[id] ?? []).isEmpty }
        XCTAssertEqual(canvas.home, CGPoint(x: 200, y: -100), "the target's own place")
        XCTAssertTrue(canvas.subviews.allSatisfy { !($0 is NSImageView) }, "the picture is not drawn")
        // Two points mend it.
        await setPath(id, points: [CGPoint(x: 0, y: 0), CGPoint(x: 100, y: 0)])
        await soon("mended") { self.store.problems[id]?.isEmpty ?? true }
        XCTAssertEqual(pathPanel.mergeField.stringValue, "0")
        // No target: the canvas and a path to edit, no place marked.
        guard case .success = await store.send(command: .setProperty(id, .target(nil))) else {
            return XCTFail("untarget")
        }
        await soon("no target") { self.canvas.home == nil }
        chooseTool(.draw)
        clickCanvas(CGPoint(x: 50, y: 50))
        await soon("still editable") { self.pathPoints(id).count == 3 }
    }

    // MARK: Draw and edit points

    /// The draw tool's clicks add points at the end; a double-click ends drawing on the select tool;
    /// Option-click inserts on the path; the select tool takes a point, a box of points, drags (one undo step
    /// a drag), types values and Delete removes.
    func testDrawAndEditPoints() async throws {
        try await openVideoShow()
        let id = try await pathFade()
        chooseTool(.draw)
        XCTAssertEqual(canvas.tool, .draw)
        let a = CGPoint(x: -400, y: 200)
        let b = CGPoint(x: 0, y: 300)
        let c = CGPoint(x: 400, y: -100)
        clickCanvas(a)
        clickCanvas(b)
        await expectPoints(id, [a, b], "two clicks")
        clickCanvas(c, clicks: 1)
        clickCanvas(c, clicks: 2)
        await expectPoints(id, [a, b, c], "a double-click adds no second point")
        XCTAssertEqual(canvas.tool, .select, "a double-click ends drawing")
        XCTAssertTrue(pathPanel.toolButtons[0].lit)
        // Option-click with the draw tool inserts on the path, here halfway along the first piece.
        chooseTool(.draw)
        clickCanvas(CGPoint(x: -200, y: 260), flags: .option)
        await soon("a point inserted on the path") { self.pathPoints(id).count == 4 }
        let inserted = pathPoints(id)[1]
        XCTAssertEqual(inserted.x, -200, accuracy: 25)
        XCTAssertEqual(inserted.y, 250, accuracy: 25)
        XCTAssertEqual(pathPoints(id)[0], a)
        XCTAssertEqual(pathPoints(id)[2], b)
        XCTAssertEqual(canvas.selection, [1], "the new point is selected")
        // Select tool: a drag moves the point; the whole drag is one undo step.
        chooseTool(.select)
        let moved = CGPoint(x: -100, y: -200)
        dragCanvas(from: inserted, to: moved, via: [CGPoint(x: -150, y: 0), CGPoint(x: -120, y: -100)])
        await soon("dragged") {
            self.pathPoints(id).count == 4
                && hypot(self.pathPoints(id)[1].x - moved.x, self.pathPoints(id)[1].y - moved.y) < 1
        }
        await wc.editor.undo()
        await soon("one undo takes the whole drag back") {
            self.pathPoints(id).count == 4
                && hypot(self.pathPoints(id)[1].x - inserted.x, self.pathPoints(id)[1].y - inserted.y) < 1
        }
        await wc.editor.redo()
        await soon("redo") { self.pathPoints(id)[1].x == moved.x }
        // Box-select two points and drag them together.
        canvas.select([])
        dragCanvas(from: CGPoint(x: -450, y: 350), to: CGPoint(x: 50, y: 150))
        XCTAssertEqual(Set(canvas.selection), [0, 2], "the points inside the box")
        dragCanvas(from: a, to: CGPoint(x: a.x, y: a.y - 50))
        await soon("both followed") { self.pathPoints(id)[0].y == 150 && self.pathPoints(id)[2].y == 250 }
        XCTAssertEqual(pathPoints(id)[1], moved)
        // Typing a value into the selected point's box moves it.
        canvas.select([3])
        XCTAssertFalse(pathPanel.pointXField.isHidden)
        try typeInto(pathPanel.pointXField, "321.5")
        await soon("typed x") { self.pathPoints(id)[3].x == 321.5 }
        XCTAssertEqual(pathPanel.pointXField.stringValue, "321.5")
        // Delete removes the selected points; a path may go on shrinking to none.
        canvas.select([1, 2])
        let key = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: wc.window?.windowNumber ?? 0,
                context: nil, characters: "\u{7F}", charactersIgnoringModifiers: "\u{7F}", isARepeat: false, keyCode: 51
            ))
        canvas.keyDown(with: key)
        await soon("the two removed") { self.pathPoints(id).count == 2 }
        canvas.select([0, 1])
        canvas.keyDown(with: key)
        await soon("a path may go to none") { self.pathPoints(id).isEmpty }
        await soon("a broken Fade") { !(self.store.problems[id] ?? []).isEmpty }
    }

    // MARK: Shape tools

    /// The circle tool: a press-drag makes a ring of 24 points closed on the press point; the flips, the quarter turn
    /// (Option the other way) and reverse act on the selected points, all if none; the help button lists the keys.
    func testShapeTools() async throws {
        try await openVideoShow()
        let id = try await pathFade()
        chooseTool(.circle)
        dragCanvas(from: CGPoint(x: -200, y: 0), to: CGPoint(x: 200, y: 0))
        await soon("a ring") { self.pathPoints(id).count == 25 }
        let ring = pathPoints(id)
        XCTAssertEqual(ring.first?.x ?? 0, -200, accuracy: 0.2)
        XCTAssertEqual(ring.last?.x ?? 0, -200, accuracy: 0.2, "it ends where it started")
        XCTAssertEqual(ring[12].x, 200, accuracy: 0.2, "the far side is the diameter's end")
        XCTAssertEqual(ring[6].y.magnitude, 200, accuracy: 0.5, "a quarter of the way round, at the top or bottom")
        // A fresh path to shape.
        let line = [CGPoint(x: 0, y: 0), CGPoint(x: 200, y: 0), CGPoint(x: 200, y: 100), CGPoint(x: 400, y: 100)]
        await setPath(id, points: line)
        // Flip vertical about the middle of all the points (none selected).
        canvas.select([])
        pathPanel.flipVerticalButton.performClick(nil)
        await expectPoints(
            id, [CGPoint(x: 0, y: 100), CGPoint(x: 200, y: 100), CGPoint(x: 200, y: 0), CGPoint(x: 400, y: 0)],
            "flipped top to bottom")
        pathPanel.flipHorizontalButton.performClick(nil)
        await expectPoints(
            id, [CGPoint(x: 400, y: 100), CGPoint(x: 200, y: 100), CGPoint(x: 200, y: 0), CGPoint(x: 0, y: 0)],
            "flipped left to right")
        // Reverse swaps the start and the end.
        pathPanel.reverseButton.performClick(nil)
        await expectPoints(
            id, [CGPoint(x: 0, y: 0), CGPoint(x: 200, y: 0), CGPoint(x: 200, y: 100), CGPoint(x: 400, y: 100)],
            "reversed")
        // A clockwise quarter turn of the two middle points only, about their own centre.
        canvas.select([1, 2])
        pathPanel.turnButton.performClick(nil)
        await expectPoints(
            id, [CGPoint(x: 0, y: 0), CGPoint(x: 150, y: 50), CGPoint(x: 250, y: 50), CGPoint(x: 400, y: 100)], "turned"
        )
        // The keys' help.
        pathPanel.helpButton.performClick(nil)
        let help = try XCTUnwrap(pathPanel.helpPopover, "the help popover")
        XCTAssertTrue(help.isShown)
        XCTAssertTrue(
            (help.contentViewController?.view.subviews.compactMap { ($0 as? NSTextField)?.stringValue } ?? []).contains
            { $0.contains(loc("inspector.fadePath.help.text").prefix(20)) })
        help.close()
    }

    // MARK: Canvas settings

    /// A Fade's path: Return gives the keys back from its boxes, a pinch zooms, and another cue's canvas
    /// opens on its own path.
    func testAFadePathsBoxesPinchAndViewFollowTheNetworkCues() async throws {
        try await openVideoShow()
        let id = try await pathFade()
        await setPath(id, points: [CGPoint(x: -300, y: -200), CGPoint(x: 100, y: 200)])
        canvas.select([1])
        let typed: [(NSTextField, String)] = [
            (pathPanel.widthField, "2000"), (pathPanel.heightField, "1000"), (pathPanel.mergeField, "20"),
            (pathPanel.pointXField, "120"), (pathPanel.pointYField, "210"),
        ]
        for (field, text) in typed {
            try typeInto(field, text)
            XCTAssertFalse(wc.window?.firstResponder is NSText, "Return gave the keys back from \(text)")
        }
        let before = canvas.scale
        let pinch = GestureEvent()
        pinch.mag = 1
        canvas.magnify(with: pinch)
        XCTAssertEqual(canvas.scale, before * 2, accuracy: 1e-9)
        canvas.pan = CGPoint(x: 900, y: 900)
        let other = try await pathFade()
        await setPath(other, points: [CGPoint(x: -10, y: 0), CGPoint(x: 10, y: 0)])
        await soon("the other cue's canvas") { self.canvas.points.first?.x == -10 }
        XCTAssertEqual(canvas.zoom, 1)
        XCTAssertEqual(canvas.pan, .zero)
    }

    /// Width and height typed redraw the box with the points as they were; the origin pop-up moves only the
    /// axes; zoom buttons zoom; a bad number is refused; Reset Points empties the path.
    func testCanvasSettings() async throws {
        try await openVideoShow()
        let id = try await pathFade()
        let pts = [CGPoint(x: -300, y: -200), CGPoint(x: 100, y: 200)]
        await setPath(id, points: pts)
        try typeInto(pathPanel.widthField, "2000")
        try typeInto(pathPanel.heightField, "1000")
        await soon("the size stored") { self.pathModel(id).width == 2000 && self.pathModel(id).height == 1000 }
        XCTAssertEqual(pathPoints(id), pts, "the path keeps its values")
        XCTAssertEqual(canvas.model.width, 2000)
        let before = canvas.scale
        choose(pathPanel.originPopup, loc("inspector.fadePath.origin.top_left"))
        await soon("the origin stored") { self.pathModel(id).origin == "top_left" }
        XCTAssertEqual(pathPoints(id), pts, "the origin moves the axes only")
        XCTAssertEqual(canvas.scale, before, accuracy: 1e-9)
        pathPanel.zoomInButton.performClick(nil)
        XCTAssertGreaterThan(canvas.zoom, 1)
        pathPanel.zoomOutButton.performClick(nil)
        pathPanel.zoomOutButton.performClick(nil)
        XCTAssertLessThan(canvas.zoom, 1)
        let scroll = try XCTUnwrap(
            CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: 10, wheel2: -7, wheel3: 0)
                .flatMap { NSEvent(cgEvent: $0) })
        let panned = canvas.pan
        canvas.scrollWheel(with: scroll)
        XCTAssertNotEqual(canvas.pan, panned, "a scroll pans")
        // A bad size is refused with the reason and nothing stored.
        try typeInto(pathPanel.widthField, "0")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.fadePath.badSize"))
        XCTAssertEqual(pathModel(id).width, 2000)
        XCTAssertEqual(pathPanel.widthField.stringValue, "2000")
        try typeInto(pathPanel.mergeField, "150")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.fadePath.badMerge"))
        try typeInto(pathPanel.mergeField, "30")
        await soon("merge stored") { self.pathModel(id).merge == 0.3 }
        // Reset Points empties the path; that is one undo step.
        pathPanel.resetPointsButton.performClick(nil)
        await soon("emptied") { self.pathPoints(id).isEmpty }
        XCTAssertEqual(pathPanel.mergeField.stringValue, loc("inspector.fadePath.merge.none"))
        await wc.editor.undo()
        await soon("undone") { self.pathPoints(id) == pts }
    }

    // MARK: Axes pop-up

    /// Parameters on Custom, X axis a scale and Y axis a scale: the path's x and y mean scales and running
    /// the Fade scales the target along it; back to Translation restores x and y.
    func testAxesPopup() async throws {
        try await openVideoShow()
        let s = await makeCustom(width: 120)
        let id = try await pathFade(seconds: 2)
        XCTAssertEqual(pathPanel.parametersPopup.indexOfSelectedItem, 1, "Translation by default")
        choose(pathPanel.parametersPopup, loc("inspector.fadePath.parameters.custom"))
        XCTAssertFalse(pathPanel.xAxisPopup.isHiddenOrHasHiddenAncestor, "the axes' pop-ups come up")
        choose(pathPanel.xAxisPopup, loc("inspector.fadePath.axis.scale_x"))
        choose(pathPanel.yAxisPopup, loc("inspector.fadePath.axis.scale_y"))
        await soon("the axes stored") { self.pathModel(id).x == "scale_x" && self.pathModel(id).y == "scale_y" }
        XCTAssertEqual(pathPanel.parametersPopup.indexOfSelectedItem, 2)
        // The scale doubles along a path from (s, s) to (2s, 2s).
        await setPath(id, points: [CGPoint(x: s, y: s), CGPoint(x: 2 * s, y: 2 * s)])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        let small = await litCount(near: .zero)
        try await perform(.startSelected, on: id)
        try await play(2.3)
        let big = await litCount(near: .zero)
        XCTAssertGreaterThan(
            Double(big), Double(small) * 2.5, "twice as wide, four times the area: \(small) then \(big)")
        // Back to Translation.
        choose(pathPanel.parametersPopup, loc("inspector.fadePath.parameters.translation"))
        await soon("translation restored") {
            self.pathModel(id).x == "translation_x" && self.pathModel(id).y == "translation_y"
        }
        XCTAssertTrue(pathPanel.xAxisPopup.isHiddenOrHasHiddenAncestor)
    }

    // MARK: Run along the path

    /// A playing custom Video cue, a Fade of 4 s along a three-point path: the cue follows the path at one speed,
    /// half way at 2 s, at the end at 4 s, and stays there; the Curve tab's curve has no effect.
    func testRunAlongThePath() async throws {
        try await openVideoShow()
        await makeCustom()
        let id = try await pathFade(seconds: 4)
        await setPath(id, points: Self.corner)
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await expectPlace(.zero, "at home")
        try await perform(.startSelected, on: id)
        try await play(2)
        // 2 s of 4: 550 of 1100 along: 600 right then back up 50 (an even speed, not the S-curve's).
        try await expectPlace(CGPoint(x: 550, y: 0), "half way along the length")
        try await play(1.4)
        // 3.4 s: 935 along: 600 right then 335 down.
        try await expectPlace(CGPoint(x: 600, y: -335), "on the second piece")
        try await play(1.2)
        try await expectPlace(CGPoint(x: 600, y: -500), "at the red end")
        try await play(1)
        try await expectPlace(CGPoint(x: 600, y: -500), "it stays there")
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "the target plays on")
    }

    // MARK: Merge

    /// The target off the path's start and merge 25 %: it moves onto the path, on it by a quarter of the time,
    /// then follows it; with merge 0 % it jumps to the start.
    func testMerge() async throws {
        try await openVideoShow()
        await makeCustom(at: CGPoint(x: -300, y: 0))
        let merged = try await pathFade(seconds: 4)
        await setPath(merged, points: Self.corner, ["merge": .double(0.25)])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await expectPlace(CGPoint(x: -300, y: 0), "at home")
        try await perform(.startSelected, on: merged)
        try await play(0.5)
        let on = await whereIsIt()
        XCTAssertLessThan(on?.x ?? 0, 100, "still coming onto the path")
        XCTAssertGreaterThan(on?.x ?? -1000, -300, "already off its home")
        try await play(0.5)
        // A quarter in: 275 along (a quarter of 1100) the path.
        try await expectPlace(CGPoint(x: 275, y: 0), "on the path by a quarter of the time")
        try await play(3)
        try await expectPlace(CGPoint(x: 600, y: -500), "at the end")

        // Merge 0: from home at once to the path's start.
        try await perform(.stopSelected, on: Self.still)
        await makeCustom(at: CGPoint(x: -300, y: 0))
        let jump = try await pathFade(seconds: 4)
        await setPath(jump, points: Self.corner, ["merge": .double(0)])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: jump)
        try await play(0.2)
        let at = await whereIsIt()
        XCTAssertGreaterThan(at?.x ?? -1000, -60, "it jumped to the start: \(String(describing: at))")
        XCTAssertLessThan(at?.x ?? 1000, 120)
    }

    // MARK: Smooth and straight

    /// The same three points, Smooth path off then on: the track is straight, then rounds; the drawing is the
    /// curve the engine follows; the setting is the same one OSC reads (the path's `smooth` field).
    func testSmoothAndStraight() async throws {
        try await openVideoShow()
        await makeCustom()
        let id = try await pathFade(seconds: 4)
        await setPath(id, points: Self.corner)
        XCTAssertFalse(pathPanel.smoothCheck.state == .on)
        XCTAssertEqual(PathShape.polyline(canvas.points, smooth: false), Self.corner, "straight drawing")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(1.2)
        // 1.2 s of 4: 330 of 1100 along the straight line: (330, 0), exactly on the axis.
        let straightSeen = await whereIsIt()
        let straight = try XCTUnwrap(straightSeen)
        XCTAssertEqual(straight.y, 0, accuracy: 8, "straight between the points")
        XCTAssertEqual(straight.x, 330, accuracy: 15)

        await app.perform(.stopAll, on: wc, cues: []).value
        pathPanel.smoothCheck.state = .on
        fire(pathPanel.smoothCheck)
        await soon("smooth stored") { self.pathModel(id).smooth }
        XCTAssertGreaterThan(
            PathShape.polyline(canvas.points, smooth: true).count, 16, "the curve is drawn with its steps")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(1.2)
        let roundSeen = await whereIsIt()
        let round = try XCTUnwrap(roundSeen)
        XCTAssertGreaterThan(abs(round.y), 14, "the track leaves the straight line: \(round)")
    }

    // MARK: Loop

    /// Loop ticked: the Fade repeats the whole fade each duration until stopped, so a second later than its
    /// duration it is a quarter of the way again; unticked it ends at the red end.
    func testLoop() async throws {
        try await openVideoShow()
        await makeCustom()
        let id = try await pathFade(seconds: 4)
        await setPath(id, points: Self.corner)
        pathPanel.loopCheck.state = .on
        fire(pathPanel.loopCheck)
        await soon("loop stored") { self.pathModel(id).looped }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(5)
        XCTAssertEqual(status(id), loc("cue.state.running"), "it goes round again")
        // 1 s into the second pass: 275 along the path.
        try await expectPlace(CGPoint(x: 275, y: 0), "a quarter of the way along again")
        await app.perform(.stopAll, on: wc, cues: []).value
        pathPanel.loopCheck.state = .off
        fire(pathPanel.loopCheck)
        await soon("loop off") { !self.pathModel(id).looped }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(5)
        XCTAssertNil(status(id), "ended")
        try await expectPlace(CGPoint(x: 600, y: -500), "at the end")
    }

    // MARK: Relative path

    /// Relative: the path is added to where the target is, each run again: the target at (200, 100), a path to (300, 0)
    /// ends at (500, 100), run again (800, 100).
    func testRelativePath() async throws {
        try await openVideoShow()
        await makeCustom(at: CGPoint(x: 200, y: 100))
        let id = try await pathFade(seconds: 1)
        choose(fg.modePopup, 1)
        await soon("relative") { self.kind(id)?["mode"]?.stringValue == "relative" }
        XCTAssertEqual(canvas.home, .zero, "relative: the path starts from the origin")
        await setPath(id, points: [CGPoint(x: 0, y: 0), CGPoint(x: 300, y: 0)])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await expectPlace(CGPoint(x: 200, y: 100), "where it was")
        try await perform(.startSelected, on: id)
        try await play(1.3)
        try await expectPlace(CGPoint(x: 500, y: 100), "the path added to it")
        try await perform(.startSelected, on: id)
        try await play(1.3)
        try await expectPlace(CGPoint(x: 800, y: 100), "added again")
    }

    // MARK: Stop target when done, in Path

    /// Stop target ticked, Path: at the path's end the target stops and leaves the stage; unticked it keeps
    /// playing there.
    func testStopTargetWhenDoneInPath() async throws {
        try await openVideoShow()
        await makeCustom()
        let id = try await pathFade(seconds: 1)
        await setPath(id, points: [CGPoint(x: 0, y: 0), CGPoint(x: 300, y: 0)])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(1.3)
        XCTAssertEqual(status(Self.still), loc("cue.state.running"), "unticked: it plays on at the end")
        try await expectPlace(CGPoint(x: 300, y: 0), "there")
        tick(fg.stopCheck)
        await soon("stop target stored") { self.kind(id)?["stop_target_when_done"] == .bool(true) }
        try await perform(.startSelected, on: id)
        try await play(1.3)
        await soon("the target stopped with the path") { self.status(Self.still) == nil }
        let gone = await whereIsIt()
        XCTAssertNil(gone, "it left the stage")
    }

    // MARK: Path undo and reopen

    /// Two drags of points one after the other are two undo steps, not one (each drag has its own
    /// coalesce key).
    func testTwoPathDragsAreTwoUndoSteps() async throws {
        try await openVideoShow()
        let id = try await pathFade()
        chooseTool(.draw)
        let pts = [CGPoint(x: -300, y: 100), CGPoint(x: 300, y: -100)]
        for p in pts { clickCanvas(p) }
        await expectPoints(id, pts, "two points")
        chooseTool(.select)
        let first = CGPoint(x: -300, y: -200)
        dragCanvas(from: pts[0], to: first, via: [CGPoint(x: -300, y: 0)])
        await expectPoints(id, [first, pts[1]], "the first drag")
        let second = CGPoint(x: 300, y: 200)
        dragCanvas(from: pts[1], to: second, via: [CGPoint(x: 300, y: 50)])
        await expectPoints(id, [first, second], "the second drag")
        await wc.editor.undo()
        await expectPoints(id, [first, pts[1]], "one undo takes only the second drag back")
        await wc.editor.undo()
        await expectPoints(id, pts, "the next takes the first back")
    }

    /// Three points drawn, one moved, Smooth changed: each undo takes one edit back (a drag is one), down to the
    /// empty path; redo restores; the saved show reopened has the path, its settings and the switch.
    func testPathUndoAndReopen() async throws {
        try await openVideoShow()
        let id = try await pathFade()
        chooseTool(.draw)
        let pts = [CGPoint(x: -300, y: 100), CGPoint(x: 0, y: 250), CGPoint(x: 300, y: -100)]
        for p in pts { clickCanvas(p) }
        await expectPoints(id, pts, "three points")
        chooseTool(.select)
        dragCanvas(from: pts[1], to: CGPoint(x: 0, y: -250), via: [CGPoint(x: 0, y: 100), CGPoint(x: 0, y: -100)])
        await expectPoints(id, [pts[0], CGPoint(x: 0, y: -250), pts[2]], "dragged")
        pathPanel.smoothCheck.state = .on
        fire(pathPanel.smoothCheck)
        await soon("smooth") { self.pathModel(id).smooth }
        await wc.editor.undo()
        await soon("smooth undone") { !self.pathModel(id).smooth && self.pathPoints(id).count == 3 }
        await wc.editor.undo()
        await expectPoints(id, pts, "the drag undone in one step")
        await wc.editor.undo()
        await expectPoints(id, Array(pts.prefix(2)), "the third point")
        await wc.editor.undo()
        await expectPoints(id, [pts[0]], "the second point")
        await wc.editor.undo()
        await expectPoints(id, [], "the first point: back to the empty path")
        await wc.editor.redo()
        await expectPoints(id, [pts[0]], "redo")
        for _ in 0..<4 { await wc.editor.redo() }
        await expectPoints(id, [pts[0], CGPoint(x: 0, y: -250), pts[2]], "all redone")
        await soon("smooth back") { self.pathModel(id).smooth }
        await setPath(id, ["merge": .double(0.4), "loop": .bool(true), "width": .double(1600)])
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        let copy = engine.folder.appendingPathComponent("reopened-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: folder, to: copy)
        let reopened = Rig(
            engine: engine, workspace: try await engine.open(path: copy.appendingPathComponent("Video.openlab").path))
        let connected = await reopened.connect()
        XCTAssertTrue(connected)
        let there = FadePathModel(kind: reopened.store.model?.cue(id)?.raw["kind"])
        XCTAssertEqual(there.points, [pts[0], CGPoint(x: 0, y: -250), pts[2]])
        XCTAssertTrue(there.on)
        XCTAssertTrue(there.smooth)
        XCTAssertTrue(there.looped)
        XCTAssertEqual(there.merge, 0.4)
        XCTAssertEqual(there.width, 1600)
        reopened.client.stop()
    }

    // MARK: Path edits while running

    /// A Fade running along its path: a point moved and merge changed mid-run leave the run on the path it began with;
    /// running it again uses the new one.
    func testPathEditsWhileRunning() async throws {
        try await openVideoShow()
        await makeCustom()
        let id = try await pathFade(seconds: 4)
        await setPath(id, points: [CGPoint(x: 0, y: 0), CGPoint(x: 800, y: 0)])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(1)
        try await expectPlace(CGPoint(x: 200, y: 0), "a quarter of the way")
        chooseTool(.select)
        dragCanvas(from: CGPoint(x: 800, y: 0), to: CGPoint(x: 800, y: -400))
        await expectPoints(id, [CGPoint(x: 0, y: 0), CGPoint(x: 800, y: -400)], "moved while it runs")
        try await setMerge(id, 0.5)
        try await play(3.2)
        try await expectPlace(CGPoint(x: 800, y: 0), "it ended on the path it began with")
        try await perform(.stopSelected, on: Self.still)
        await makeCustom()
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(4.2)
        try await expectPlace(CGPoint(x: 800, y: -400), "run again: the new path")
    }

    func setMerge(_ id: ModelID, _ merge: Double) async throws {
        try typeInto(pathPanel.mergeField, GeometryControls.number(merge * 100))
        await soon("merge stored") { self.pathModel(id).merge == merge }
    }

    // MARK: Path past the limits

    /// A point at x 100000 is drawn and kept and the Fade runs on (the target stops at its limit); a 1001st point
    /// is refused with a message and nothing added.
    func testPathPastTheLimits() async throws {
        try await openVideoShow()
        await makeCustom()
        let id = try await pathFade(seconds: 1)
        await setPath(id, points: [CGPoint(x: 0, y: 0), CGPoint(x: 100, y: 0)])
        canvas.select([1])
        try typeInto(pathPanel.pointXField, "100000")
        await soon("kept") { self.pathPoints(id).last?.x == 100000 }
        XCTAssertEqual(canvas.points.last?.x, 100000)
        XCTAssertTrue(store.problems[id]?.isEmpty ?? true, "no warning for a far point")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.5)
        XCTAssertEqual(status(id), loc("cue.state.running"), "the Fade runs on")
        try await play(1)
        XCTAssertNil(status(id))
        XCTAssertEqual(pathPoints(id).count, 2)
        // 1000 points: a click with the draw tool adds none and says why.
        let many = (0..<FadePathModel.maxPoints).map { CGPoint(x: Double($0), y: Double($0 % 50)) }
        await setPath(id, points: many)
        chooseTool(.draw)
        clickCanvas(CGPoint(x: 10, y: 10))
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.fadePath.tooMany"))
        XCTAssertEqual(pathPoints(id).count, FadePathModel.maxPoints)
        XCTAssertEqual(canvas.points.count, FadePathModel.maxPoints)
        wc.inspector.messageLabel.stringValue = ""
        clickCanvas(CGPoint(x: 10, y: 10), flags: .option)
        XCTAssertEqual(
            wc.inspector.messageLabel.stringValue, loc("inspector.fadePath.tooMany"), "an insert is refused too")
        XCTAssertEqual(pathPoints(id).count, FadePathModel.maxPoints)
    }

    // MARK: Path in Show Mode

    /// Show Mode on: the tools, points, settings, the pop-ups and the switch are off, the path stays drawn and the
    /// Fade runs; leaving Show Mode restores editing.
    func testPathInShowMode() async throws {
        try await openVideoShow()
        await makeCustom()
        let id = try await pathFade(seconds: 1)
        await setPath(id, points: [CGPoint(x: 0, y: 0), CGPoint(x: 300, y: 0)])
        choose(pathPanel.parametersPopup, loc("inspector.fadePath.parameters.custom"))
        wc.setShowMode(true)
        await soon("Show Mode") { self.store.showMode && self.pathPanel.isLocked }
        let off: [NSControl] =
            pathPanel.toolButtons + [
                pathPanel.parametersPopup, pathPanel.xAxisPopup, pathPanel.yAxisPopup, pathPanel.originPopup,
                pathPanel.widthField, pathPanel.heightField, pathPanel.mergeField, pathPanel.smoothCheck,
                pathPanel.loopCheck,
                pathPanel.zoomInButton, pathPanel.zoomOutButton, pathPanel.resetPointsButton,
                pathPanel.flipVerticalButton,
                pathPanel.flipHorizontalButton, pathPanel.turnButton, pathPanel.reverseButton, fg.modeSwitch,
            ]
        for c in off { XCTAssertFalse(c.isEnabled, "\(c.accessibilityIdentifier()) is off in Show Mode") }
        chooseTool(.draw)
        XCTAssertEqual(canvas.tool, .select, "the tool strip does nothing")
        canvas.tool = .draw
        clickCanvas(CGPoint(x: 100, y: 100))
        dragCanvas(from: CGPoint(x: 300, y: 0), to: CGPoint(x: 300, y: 200))
        try await play(0)
        XCTAssertEqual(pathPoints(id), [CGPoint(x: 0, y: 0), CGPoint(x: 300, y: 0)], "nothing edited")
        XCTAssertEqual(canvas.points.count, 2, "the path stays drawn")
        // The Fade runs.
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(1.3)
        try await expectPlace(CGPoint(x: 300, y: 0), "the Fade runs in Show Mode")
        wc.setShowMode(false)
        await soon("edit mode") { !self.store.showMode && !self.pathPanel.isLocked }
        XCTAssertTrue(pathPanel.widthField.isEnabled)
        XCTAssertTrue(pathPanel.toolButtons[0].isEnabled)
        canvas.tool = .draw
        clickCanvas(CGPoint(x: 100, y: 100))
        await soon("editing again") { self.pathPoints(id).count == 3 }
    }

    // MARK: Path with a wrong or no target

    /// A Fade with no target, Path chosen: the canvas with its box, editable; aimed at a Fade (not a Video cue) the
    /// Geometry tab goes; back at a Video cue it returns, still in Path with its path.
    func testPathWithAWrongOrNoTarget() async throws {
        try await openVideoShow()
        let loud = try await fade(on: Self.movie, seconds: 1)
        let id = try await pathFade(seconds: 1)
        guard case .success = await store.send(command: .setProperty(id, .target(nil))) else {
            return XCTFail("untarget")
        }
        await soon("no target") { self.canvas.home == nil && self.tabs().contains("fadeGeometry") }
        XCTAssertTrue(pathPanel.view.isHidden == false)
        XCTAssertGreaterThan(canvas.bounds.width, 100)
        chooseTool(.draw)
        clickCanvas(CGPoint(x: -100, y: 0))
        clickCanvas(CGPoint(x: 100, y: 50))
        await expectPoints(id, [CGPoint(x: -100, y: 0), CGPoint(x: 100, y: 50)], "editable with no target")
        guard case .success = await store.send(command: .setProperty(id, .target(loud))) else {
            return XCTFail("retarget")
        }
        await soon("a Fade is no Video target") { !self.tabs().contains("fadeGeometry") }
        guard case .success = await store.send(command: .setProperty(id, .target(Self.still))) else {
            return XCTFail("back")
        }
        await soon("the tab returns") { self.tabs().contains("fadeGeometry") }
        try await show(id, tab: "fadeGeometry")
        XCTAssertEqual(fg.modeSwitch.selectedSegment, 1, "still Path")
        XCTAssertEqual(canvas.points, [CGPoint(x: -100, y: 0), CGPoint(x: 100, y: 50)])
    }

    // MARK: Pure shape maths

    /// The drawing is the engine's curve: a Catmull-Rom through the points, 16 steps a stretch, ends held.
    func testPathShapeFollowsTheEnginesCurve() {
        let pts = [CGPoint(x: 0, y: 0), CGPoint(x: 600, y: 0), CGPoint(x: 600, y: -500)]
        let line = PathShape.polyline(pts, smooth: true)
        XCTAssertEqual(line.count, 2 * PathShape.smoothSteps + 1)
        XCTAssertEqual(line[0], pts[0])
        XCTAssertEqual(line[16].x, 600, accuracy: 1e-9)
        XCTAssertEqual(line[16].y, 0, accuracy: 1e-9)
        XCTAssertEqual(line.last, pts[2])
        XCTAssertEqual(
            PathShape.polyline(Array(pts.prefix(2)), smooth: true), Array(pts.prefix(2)), "two points stay a line")
        let near = PathShape.nearest(to: CGPoint(x: 300, y: 40), points: pts, smooth: false)
        XCTAssertEqual(near?.after, 0)
        XCTAssertEqual(near?.place.y ?? 1, 0, accuracy: 1e-9)
        XCTAssertNil(PathShape.nearest(to: .zero, points: [pts[0]], smooth: false))
    }
}
