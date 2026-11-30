// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The Geometry tabs of a Video cue and of a Fade cue aimed at one (#870; VID-04, VID-05; QLab 5
/// manual pp. 212-214, 242-247), one test per flow of the issue's checklist (as amended by its
/// QLab captures), each on the real engine with a stage host on a virtual display: the operator's
/// action in the inspector, then what the inspector draws and what the stage shows.
extension VideoCueTests {
    // MARK: Helpers

    /// Where `view` lies in the selected tab's view, y down from its top.
    func frameInTab(_ view: NSView) throws -> NSRect {
        let tab = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
        tab.layoutSubtreeIfNeeded()
        var r = view.convert(view.bounds, to: tab)
        if !tab.isFlipped { r.origin.y = tab.bounds.height - r.maxY }
        return r
    }

    /// The colours read, each named by the card colour its strongest channels make (a picture
    /// drawn through Core Image is not quite the card's): "red", "green", "blue", "yellow",
    /// "black", else "other".
    func dominant(_ colours: [[UInt8]]) -> [String] {
        colours.map { c in
            guard c.count >= 3 else { return "other" }
            let (r, g, b) = (Int(c[0]), Int(c[1]), Int(c[2]))
            switch (r > 150, g > 150, b > 150, max(r, g, b) < 50) {
            case (_, _, _, true): return "black"
            case (true, false, false, _): return "red"
            case (false, true, false, _): return "green"
            case (false, false, true, _): return "blue"
            case (true, true, false, _): return "yellow"
            default: return "other"
            }
        }
    }

    /// The colours the preview `t` draws at fractions of its stage box (from its top left).
    func previewColours(_ t: GeometryThumbnail, _ points: [[Double]]) throws -> [[UInt8]] {
        t.layoutSubtreeIfNeeded()
        let rep = try XCTUnwrap(t.bitmapImageRepForCachingDisplay(in: t.bounds))
        t.cacheDisplay(in: t.bounds, to: rep)
        let scale = Double(rep.pixelsWide) / Double(t.bounds.width)
        let box = t.stageRect
        return points.map { p -> [UInt8] in
            let x = (box.minX + box.width * p[0]) * scale
            let y = (box.minY + box.height * p[1]) * scale
            guard let c = rep.colorAt(x: Int(x), y: Int(y))?.usingColorSpace(.sRGB) else { return [] }
            return [UInt8(c.redComponent * 255), UInt8(c.greenComponent * 255), UInt8(c.blueComponent * 255), 255]
        }
    }

    /// Kind fields of `id` set as an edit would.
    func setKind(_ id: ModelID, _ fields: [String: JSONValue], line: UInt = #line) async {
        guard case .success = await store.send(command: .setProperty(id, .kindFields(fields))) else {
            return XCTFail("the engine refused \(fields)", line: line)
        }
    }

    /// The Video show's still (288 x 160) in custom mode, `scale` times its size, in the middle of
    /// its 1920 x 1080 stage.
    func customStill(scale: Double = 3) async {
        await setKind(
            Self.still, ["fill_stage": .bool(false), "scale": VideoGeometry.pairJSON(CGPoint(x: scale, y: scale))])
    }

    /// The colours the Video show's stage shows at stage pixels `points`.
    func stageColours(_ points: [CGPoint]) async -> [String] {
        let pts = points.map { [Double($0.x) / 1920, Double($0.y) / 1080] }
        return named(await colours(Self.stage, pts))
    }

    func orientation(of id: ModelID) -> Orientation { Orientation(json: kind(id)?["orientation"]) }

    var vg: GeometryControls { wc.inspector.geometry }

    /// What the X, Y and Z rotation fields read.
    func angles(_ r: AxisRotationControl) -> [String] { r.fields.map(\.stringValue) }
    func angles(of g: GeometryControls) -> [String] { angles(g.rotation) }

    // MARK: Columns

    /// Flow "Least height": the inspector dragged to its least height, the custom fields are
    /// not what holds it open: they scroll, and the last row is below the visible area.
    func testGeometryFieldsScrollAtTheInspectorsLeastHeight() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        wc.inspectorHeightConstraint?.constant = WorkspaceWindowController.minInspectorHeight
        let window = try XCTUnwrap(wc.window)
        window.contentView?.layoutSubtreeIfNeeded()
        let scroll = try XCTUnwrap(vg.scroll)
        let document = try XCTUnwrap(scroll.documentView)
        XCTAssertEqual(
            wc.inspector.view.frame.height, WorkspaceWindowController.minInspectorHeight, accuracy: 0.5,
            "the inspector gives way to its least height")
        XCTAssertGreaterThan(document.frame.height, scroll.contentView.bounds.height, "the fields scroll")
        let anchor = vg.anchorYField.convert(vg.anchorYField.bounds, to: document)
        XCTAssertGreaterThan(anchor.maxY, scroll.contentView.bounds.height, "the last row is below the visible area")
        XCTAssertTrue(window.makeFirstResponder(vg.anchorYField), "the last field takes the focus")
        let seen = scroll.contentView.documentVisibleRect
        XCTAssertTrue(seen.contains(anchor), "taking the focus scrolls it into view: \(seen) \(anchor)")
    }

    /// Flow "Video columns, Fill Stage": the mode over the layer on the left; opacity, its reset
    /// and the smooth box on one row in the middle, the style under them; the preview takes the
    /// rest. Nothing of custom mode shows.
    func testVideoColumnsFillStage() async throws {
        try await openVideoShow()
        try await show(Self.still, tab: "geometry")
        let left = GeometryControls.leftWidth
        let middleEnd = left + GeometryControls.middleWidth + 1
        for c in [vg.modePopup, vg.layerField, vg.layerStepper] as [NSView] {
            XCTAssertLessThan(try frameInTab(c).maxX, left, "\(c.accessibilityIdentifier()) in the left column")
        }
        XCTAssertLessThan(try frameInTab(vg.modePopup).minY, try frameInTab(vg.layerField).minY, "mode over layer")
        for c in [vg.opacityField, vg.opacityReset, vg.smoothCheck, vg.stylePopup] as [NSView] {
            let r = try frameInTab(c)
            XCTAssertTrue(r.minX > left && r.maxX < middleEnd, "\(c.accessibilityIdentifier()) in the middle")
        }
        XCTAssertEqual(try frameInTab(vg.opacityField).midY, try frameInTab(vg.smoothCheck).midY, accuracy: 3)
        XCTAssertGreaterThan(try frameInTab(vg.stylePopup).minY, try frameInTab(vg.opacityField).maxY)
        let preview = try frameInTab(vg.thumbnail)
        let tab = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
        XCTAssertGreaterThanOrEqual(preview.minX, middleEnd - 0.5)
        XCTAssertEqual(preview.maxX, tab.bounds.maxX, accuracy: 0.5, "the preview fills the rest")
        XCTAssertTrue(vg.customRows.allSatisfy(\.isHidden))
        XCTAssertTrue(vg.cropFields.allSatisfy(\.isHiddenOrHasHiddenAncestor), "no crop in fill-stage mode")
        XCTAssertEqual(vg.modePopup.indexOfSelectedItem, 0)
        XCTAssertEqual(vg.stylePopup.indexOfSelectedItem, 0)
        XCTAssertEqual(vg.opacityField.stringValue, "100")
    }

    /// Flow "Video columns, Custom" (amended: the crop in the left column): the middle lists
    /// opacity, translation, scale, rotation's buttons and box, anchor, top to bottom, each with a
    /// reset; the style goes; the crop's cross is in the left column. Back to fill stage hides them,
    /// their values kept.
    func testVideoColumnsCustom() async throws {
        try await openVideoShow()
        try await show(Self.still, tab: "geometry")
        await setKind(Self.still, ["translation": VideoGeometry.pairJSON(CGPoint(x: 40, y: 0))])
        vg.modePopup.selectItem(at: 1)
        fire(vg.modePopup)
        await soon("custom") { self.kind(Self.still)?["fill_stage"] == .bool(false) }
        await soon("the rows show") { self.vg.customRows.allSatisfy { !$0.isHidden } }
        XCTAssertEqual(vg.styleRow?.isHidden, true)
        let order: [NSView] = [vg.opacityField, vg.xField, vg.scaleXField, vg.rotation.fields[0], vg.anchorXField]
        let tops = try order.map { try frameInTab($0).midY }
        XCTAssertEqual(tops, tops.sorted(), "opacity, translation, scale, rotation, anchor, top to bottom")
        for (row, reset) in [
            (vg.xField, vg.positionReset), (vg.scaleXField, vg.scaleReset), (vg.rotation.fields[2], vg.rotationReset),
            (vg.anchorXField, vg.anchorReset),
        ] {
            XCTAssertEqual(try frameInTab(row).midY, try frameInTab(reset).midY, accuracy: 4, "a reset on each row")
        }
        XCTAssertEqual(
            vg.rotation.fields.map { $0.accessibilityIdentifier() },
            ["inspector-geometry-rotation-x", "inspector-geometry-rotation-y", "inspector-geometry-rotation-z"])
        for f in vg.cropFields {
            XCTAssertLessThan(try frameInTab(f).maxX, GeometryControls.leftWidth, "crop in the left column")
            XCTAssertFalse(f.isHiddenOrHasHiddenAncestor)
        }
        // The cross: top over left and right over bottom.
        let (top, bottom, l, r) = try (
            frameInTab(vg.cropFields[0]), frameInTab(vg.cropFields[1]), frameInTab(vg.cropFields[2]),
            frameInTab(vg.cropFields[3])
        )
        XCTAssertTrue(top.maxY <= l.minY + 1 && l.maxY <= bottom.minY + 1 && l.maxX <= r.minX, "a cross")
        // Top and bottom centred over the gap between left and right, the reset beside the bottom.
        let gap = (l.maxX + r.minX) / 2
        XCTAssertEqual(top.midX, gap, accuracy: 0.5, "the top box over the gap")
        XCTAssertEqual(bottom.midX, gap, accuracy: 0.5, "the bottom box over the gap")
        XCTAssertGreaterThanOrEqual(try frameInTab(vg.cropReset).minX, bottom.maxX, "the reset beside it")
        vg.modePopup.selectItem(at: 0)
        fire(vg.modePopup)
        await soon("fill stage") { self.kind(Self.still)?["fill_stage"] == .bool(true) }
        await soon("hidden again") { self.vg.customRows.allSatisfy(\.isHidden) }
        try XCTUnwrap(wc.window).layoutIfNeeded()
        XCTAssertLessThanOrEqual(
            vg.modePopup.intrinsicContentSize.width, vg.modePopup.frame.width + 0.5, "the placement reads in full")
        XCTAssertEqual(kind(Self.still)?["translation"]?["x"]?.doubleValue, 40, "kept")
    }

    /// Flow "Fade columns": the Curve/Path switch on Curve and Take Geometry from Target at the left
    /// column's top, the stop flag, absolute/relative and Preview at its foot; a tick box for
    /// opacity, translation, scale and rotation in the middle, none ticked, the axis buttons and
    /// the type pop-up (3D) under rotation; the preview on the right.
    func testFadeColumns() async throws {
        try await openVideoShow()
        _ = try await fade(on: Self.still, seconds: 1)
        let left = GeometryControls.leftWidth
        XCTAssertEqual(fg.modeSwitch.selectedSegment, 0, "Curve")
        let tab = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
        let switchFrame = try frameInTab(fg.modeSwitch)
        XCTAssertLessThan(switchFrame.maxX, left)
        XCTAssertLessThan(switchFrame.minY, try frameInTab(fg.setFromTargetButton).minY)
        for c in [fg.stopCheck, fg.modePopup, fg.previewButton] as [NSView] {
            let r = try frameInTab(c)
            XCTAssertLessThan(r.maxX, left, "\(c.accessibilityIdentifier()) in the left column")
            XCTAssertGreaterThan(r.minY, tab.bounds.midY, "\(c.accessibilityIdentifier()) at its foot")
            XCTAssertLessThanOrEqual(r.maxY, tab.bounds.maxY + 0.5)
        }
        XCTAssertEqual(fg.modePopup.titleOfSelectedItem, loc("fade.mode.absolute"))
        let tops = try fg.checks.map { try frameInTab($0).midY }
        XCTAssertEqual(tops, tops.sorted(), "opacity, translation, scale, rotation")
        XCTAssertTrue(fg.checks.allSatisfy { $0.state == .off }, "none ticked")
        XCTAssertFalse(fg.rotation.row.isHiddenOrHasHiddenAncestor, "the X, Y, Z buttons")
        XCTAssertGreaterThan(try frameInTab(fg.rotationTypePopup).minY, try frameInTab(fg.rotation.row).maxY - 1)
        XCTAssertEqual(fg.rotationTypePopup.titleOfSelectedItem, loc("inspector.fadeGeometry.rotationType.orientation"))
        XCTAssertGreaterThanOrEqual(try frameInTab(fg.thumbnail).minX, left + GeometryControls.middleWidth)
        XCTAssertFalse(fg.thumbnail.plain, "the target's stage")
    }

    // MARK: The preview

    /// Flow "Preview not dimmed by opacity": opacity typed 0 leaves the preview's pixels as at 100 %;
    /// the cue holds 0 and the stage shows no picture.
    func testPreviewNotDimmedByOpacity() async throws {
        try await openVideoShow()
        try await show(Self.still, tab: "geometry")
        await soon("the still is read") { self.vg.thumbnail.image != nil }
        let points = [[0.25, 0.4], [0.75, 0.4], [0.25, 0.8], [0.75, 0.8]]
        let full = try previewColours(vg.thumbnail, points)
        try typeInto(vg.opacityField, "0")
        await soon("stored 0") { self.kind(Self.still)?["opacity"]?.doubleValue == 0 }
        XCTAssertEqual(vg.opacityField.stringValue, "0")
        XCTAssertEqual(try previewColours(vg.thumbnail, points), full, "the preview is not dimmed")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        let gone = try await red()
        XCTAssertEqual(gone, 0, "on the stage the picture is gone")
    }

    /// Flow "Preview shows the picture": a movie's frame and a still drawn in the stage box, not a
    /// coloured box: the card's quadrants show; fit leaves bars on a stage of another shape, fill
    /// runs past the box, stretch fills it.
    func testPreviewShowsThePicture() async throws {
        try await openVideoShow()
        for cue in [Self.movie, Self.still] {
            try await show(cue, tab: "geometry")
            await soon("its picture is read") { self.vg.thumbnail.image != nil }
            let c = dominant(
                try previewColours(vg.thumbnail, [[0.25, 0.4], [0.75, 0.4], [0.25, 0.8], [0.75, 0.8]]))
            XCTAssertEqual(c, ["red", "green", "blue", "yellow"], "the card's quadrants, not a box")
        }
        // A 4:3 stage: fit leaves bars, fill overflows, stretch fills.
        let resize = Command.setStage(
            Self.stage, .object(["type": .string("size"), "width": .int(1440), "height": .int(1080)]))
        guard case .success = await store.send(command: resize) else { return XCTFail("resize") }
        try await show(Self.still, tab: "geometry")
        func corners() throws -> [NSPoint] { try XCTUnwrap(vg.thumbnail.pictureCorners) }
        await soon("on the 4:3 stage") { self.vg.thumbnail.stage.width == 1440 }
        let box = vg.thumbnail.stageRect
        var q = try corners()
        XCTAssertGreaterThan(q[0].y, box.minY + 2, "fit: bars above and below")
        for (style, check) in [
            ("fill", { (q: [NSPoint]) in q[0].x < box.minX - 2 }),
            ("stretch", { q in abs(q[0].y - box.minY) < 1 && abs(q[0].x - box.minX) < 1 }),
        ] {
            await setKind(Self.still, ["fill_style": .string(style)])
            await soon(style) { self.vg.thumbnail.geometry.fillStyle == style }
            q = try corners()
            XCTAssertTrue(check(q), "\(style): \(q) in \(box)")
        }
    }

    /// Flow "Preview with no readable picture": a cue whose file is missing draws the stage's
    /// outline and the picture's outline named, with no coloured fill and no beep; relinking the file
    /// brings the picture in.
    func testPreviewWithNoReadablePicture() async throws {
        try await openVideoShow { folder in
            try FileManager.default.removeItem(at: folder.appendingPathComponent("media/still.png"))
        }
        try await show(Self.still, tab: "geometry")
        await sync()
        XCTAssertNil(vg.thumbnail.image)
        XCTAssertNotNil(vg.thumbnail.pictureCorners, "its outline is drawn")
        XCTAssertEqual(vg.thumbnail.label, store.model?.cue(Self.still)?.displayName)
        let inside = try previewColours(vg.thumbnail, [[0.25, 0.4], [0.75, 0.8]])
        XCTAssertTrue(
            inside.allSatisfy { ($0.prefix(3).max() ?? 255) < 80 }, "no coloured fill: the stage's dark box: \(inside)")
        // The file back: the picture comes in.
        let media = try XCTUnwrap(folder).appendingPathComponent("media/still.png")
        XCTAssertFalse(FileManager.default.fileExists(atPath: media.path))
        try writeTestMedia(media, seconds: 0)
        guard case .success = await store.send(command: .setProperty(Self.still, .media(media.path))) else {
            return XCTFail("relink")
        }
        await soon("the picture is read") { self.vg.thumbnail.image != nil }
    }

    /// Flow "Translation in the preview": typed 200, 100, the picture moves right and up on the
    /// preview and the stage alike; a drag moves it (one undo step, the boxes follow); Reset is 0, 0.
    func testTranslationInThePreview() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        let before = try XCTUnwrap(vg.thumbnail.pictureCorners)
        try typeInto(vg.xField, "200")
        try typeInto(vg.yField, "100")
        await soon("moved") { self.pair(Self.still, "translation") == CGPoint(x: 200, y: 100) }
        let after = try XCTUnwrap(vg.thumbnail.pictureCorners)
        let k = vg.thumbnail.stageRect.width / 1920
        XCTAssertEqual(after[0].x - before[0].x, 200 * k, accuracy: 0.5, "right")
        XCTAssertEqual(after[0].y - before[0].y, -100 * k, accuracy: 0.5, "up")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        // 864 x 480 from 728, 200: red at its top left quarter, black where its corner was.
        let seen = await stageColours([CGPoint(x: 900, y: 360), CGPoint(x: 560, y: 760)])
        XCTAssertEqual(seen, ["red", "black"])
        let t = vg.thumbnail
        let window = try XCTUnwrap(wc.window)
        func event(_ type: NSEvent.EventType, _ dx: CGFloat) -> NSEvent {
            let centre = t.convert(NSPoint(x: t.bounds.midX + dx, y: t.bounds.midY), to: nil)
            return NSEvent.mouseEvent(
                with: type, location: centre, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
        }
        t.mouseDown(with: event(.leftMouseDown, 0))
        t.mouseDragged(with: event(.leftMouseDragged, 50 * k))
        XCTAssertEqual(vg.xField.stringValue, "250", "the box follows")
        t.mouseUp(with: event(.leftMouseUp, 100 * k))
        await soon("dropped") { self.pair(Self.still, "translation") == CGPoint(x: 300, y: 100) }
        _ = await store.undo()
        await soon("one undo") { self.pair(Self.still, "translation") == CGPoint(x: 200, y: 100) }
        press(vg.positionReset)
        await soon("reset") { self.pair(Self.still, "translation") == .zero }
    }

    func pair(_ id: ModelID, _ key: String) -> CGPoint? {
        guard let x = kind(id)?[key]?["x"]?.doubleValue, let y = kind(id)?[key]?["y"]?.doubleValue else { return nil }
        return CGPoint(x: x, y: y)
    }

    /// Flow "Scale and its lock": locked, x 2 sets y 2 and the preview picture doubles; unlocked, y
    /// 0.5 halves only the height; a scroll on the preview scales it; Reset is 1, 1 and leaves the
    /// lock open.
    func testScaleAndItsLock() async throws {
        try await openVideoShow()
        await customStill(scale: 1)
        try await show(Self.still, tab: "geometry")
        func size() throws -> CGSize {
            let q = try XCTUnwrap(vg.thumbnail.pictureCorners)
            return CGSize(width: q[1].x - q[0].x, height: q[2].y - q[0].y)
        }
        let one = try size()
        try typeInto(vg.scaleXField, "2")
        await soon("both 2") { self.pair(Self.still, "scale") == CGPoint(x: 2, y: 2) }
        XCTAssertEqual(vg.scaleYField.stringValue, "2")
        XCTAssertEqual(try size().width, one.width * 2, accuracy: 0.5)
        press(vg.scaleLock)
        await soon("unlocked") { self.kind(Self.still)?["scale_locked"] == .bool(false) }
        try typeInto(vg.scaleYField, "0.5")
        await soon("only y") { self.pair(Self.still, "scale") == CGPoint(x: 2, y: 0.5) }
        XCTAssertEqual(try size().height, one.height * 0.5, accuracy: 0.5)
        // A scroll down grows it (QLab 5: up shrinks).
        vg.thumbnail.scale(byLines: -10)
        await soon("scrolled bigger") { (self.pair(Self.still, "scale")?.x ?? 0) > 2 }
        press(vg.scaleReset)
        await soon("reset") { self.pair(Self.still, "scale") == CGPoint(x: 1, y: 1) }
        XCTAssertEqual(kind(Self.still)?["scale_locked"], .bool(false), "the lock stays open")
    }

    // MARK: Rotation

    /// Flow "Video rotation buttons": a playing custom cue; a drag up on Z turns the picture flat on
    /// the stage and in the preview as it moves, the box counting the degrees, the cue playing on;
    /// the release is one undo step.
    func testVideoRotationButtons() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        vg.rotation.fields[2].dragForTest(points: [100, 200, 409])
        await soon("turned 90 about Z") { self.orientation(of: Self.still).near(.about(.z, 90), tolerance: 0.01) }
        XCTAssertEqual(vg.rotation.fields[2].stringValue, "90")
        // Standing up on the stage: the card's right half (green, yellow) now at its top.
        try await play(0.1)
        let seen = await stageColours([CGPoint(x: 1080, y: 324), CGPoint(x: 840, y: 756)])
        XCTAssertEqual(seen, ["yellow", "red"], "its right end at the top: \(seen)")
        let q = try XCTUnwrap(vg.thumbnail.pictureCorners)
        XCTAssertLessThan(q[1].y, q[0].y - 10, "the preview turned too: its top right corner above its top left")
        XCTAssertEqual(store.cueStates[Self.still]?.state, .running, "the cue plays on")
        _ = await store.undo()
        await soon("one undo: upright") { self.orientation(of: Self.still).isUpright }
        await soon("the fields read it again") { self.angles(of: self.vg) == ["0", "0", "0"] }
    }

    /// Flow "Video rotation about X and Y" (signs from the captures): X tips the top edge toward the
    /// audience (drawn wider), Y the left edge; the preview and the stage draw the same shape; 180
    /// about Y is the mirrored picture.
    func testVideoRotationAboutXAndY() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        await setKind(Self.still, ["orientation": Orientation.about(.x, 60).json])
        await soon { self.vg.thumbnail.geometry.orientation.near(.about(.x, 60)) }
        var q = try XCTUnwrap(vg.thumbnail.pictureCorners)
        XCTAssertGreaterThan(q[1].x - q[0].x, q[3].x - q[2].x + 2, "X: the top edge nearer, wider")
        await setKind(Self.still, ["orientation": Orientation.about(.y, 60).json])
        await soon { self.vg.thumbnail.geometry.orientation.near(.about(.y, 60)) }
        q = try XCTUnwrap(vg.thumbnail.pictureCorners)
        XCTAssertGreaterThan(q[2].y - q[0].y, q[3].y - q[1].y + 2, "Y: the left edge nearer, taller")
        // The stage draws the same shape: just inside the preview's left edge (beyond the flat
        // picture's top) is the picture; past its right edge is the stage's black.
        let p = try XCTUnwrap(
            placePicture(
                vg.thumbnail.geometry, picture: CGSize(width: 288, height: 160),
                stage: CGSize(width: 1920, height: 1080)))
        // A third of the way down the near (left) edge, past the card's barcode band.
        let nearTop = CGPoint(
            x: p.corners[0].x + (p.corners[2].x - p.corners[0].x) * 0.35 + 20,
            y: p.corners[0].y + (p.corners[2].y - p.corners[0].y) * 0.35)
        let pastRight = CGPoint(x: p.corners[1].x + 30, y: 540)
        try await play(0.1)
        let seen = await stageColours([nearTop, pastRight])
        XCTAssertEqual(seen, ["red", "black"], "\(p.corners)")
        await setKind(Self.still, ["orientation": Orientation.about(.y, 180).json])
        try await play(0.1)
        let mirrored = await stageColours([CGPoint(x: 700, y: 450), CGPoint(x: 1220, y: 450)])
        XCTAssertEqual(mirrored, ["green", "red"], "mirrored")
    }

    /// Flow "Rotation typed" (amended 2026-12-01: a typed number sets the angle): 45 in Y turns the
    /// picture to 45 about Y, the field reads 45; 400 is taken and reads back as 40; Esc leaves the
    /// picture as it is.
    func testRotationTyped() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        try typeInto(vg.rotation.fields[1], "45")
        await soon("45 about Y") { self.orientation(of: Self.still).near(.about(.y, 45)) }
        XCTAssertEqual(angles(of: vg), ["0", "45", "0"])
        try typeInto(vg.rotation.fields[1], "400")
        await soon("at 400, which is 40") { self.orientation(of: Self.still).near(.about(.y, 40)) }
        await soon("reads 40") { self.angles(of: self.vg) == ["0", "40", "0"] }
        let before = orientation(of: Self.still)
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(vg.rotation.fields[1]))
        let editor = try XCTUnwrap(window.firstResponder as? NSTextView)
        editor.insertText("90", replacementRange: NSRange(location: 0, length: (editor.string as NSString).length))
        editor.doCommand(by: #selector(NSResponder.cancelOperation(_:)))
        window.makeFirstResponder(nil)
        await sync()
        XCTAssertTrue(orientation(of: Self.still).near(before), "Esc leaves it")
        XCTAssertEqual(angles(of: vg), ["0", "40", "0"], "and the field reads its angle again")
    }

    /// A typed angle applies once, on Return: leaving the field afterwards (another cue selected)
    /// turns nothing more and adds no undo step; the fields read the next cue's angles, and after a
    /// reset the upright picture's.
    func testATypedTurnAppliesOnceAndTheBoxClearsForTheNextCue() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        try typeInto(vg.rotation.fields[1], "30")
        await soon("30 about Y") { self.orientation(of: Self.still).near(.about(.y, 30)) }
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView), "the box is left")
        click(Self.movie)
        await soon("the movie shown") { self.vg.shownCue == Self.movie }
        await sync()
        XCTAssertTrue(orientation(of: Self.still).near(.about(.y, 30)), "turned once")
        XCTAssertEqual(angles(of: vg), ["0", "0", "0"], "the upright movie reads 0")
        _ = await store.undo()
        await soon("one undo step") { self.orientation(of: Self.still).isUpright }
        // 15 then -15 about Z is at -15, not back upright; a reset makes it upright.
        click(Self.still)
        await soon { self.vg.shownCue == Self.still }
        try typeInto(vg.rotation.fields[2], "15")
        await soon("15 about Z") { self.orientation(of: Self.still).near(.about(.z, 15)) }
        try typeInto(vg.rotation.fields[2], "-15")
        await soon("at -15 about Z") { self.orientation(of: Self.still).near(.about(.z, -15)) }
        XCTAssertEqual(angles(of: vg), ["0", "0", "-15"])
        press(vg.rotationReset)
        await soon("upright") { self.orientation(of: Self.still).isUpright }
        await soon("after a reset") { self.angles(of: self.vg) == ["0", "0", "0"] }
    }

    /// Flow "Rotation angle typed" (owner decision 2026-12-01): 45 typed in Z on an upright cue sets a
    /// 45 degree turn about Z and Z reads 45; 45 typed again sends nothing (no undo step added);
    /// the typed angle is one undo step, and the fields read the angle again after undo and redo.
    func testATypedAngleSetsTheOrientation() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        try typeInto(vg.rotation.fields[2], "45")
        await soon("45 about Z") { self.orientation(of: Self.still).near(.about(.z, 45), tolerance: 1e-9) }
        await soon("Z reads 45") { self.angles(of: self.vg) == ["0", "0", "45"] }
        let stored = orientation(of: Self.still)
        try typeInto(vg.rotation.fields[2], "45")
        await sync()
        XCTAssertEqual(orientation(of: Self.still), stored, "the same angle again changes nothing")
        XCTAssertEqual(angles(of: vg), ["0", "0", "45"])
        _ = await store.undo()
        await soon("one undo step: upright") { self.orientation(of: Self.still).isUpright }
        await soon("the fields read it again") { self.angles(of: self.vg) == ["0", "0", "0"] }
        _ = await store.redo()
        await soon("redone") { self.orientation(of: Self.still).near(stored) }
        await soon { self.angles(of: self.vg) == ["0", "0", "45"] }
    }

    /// Flow "Turned cue shows its angles": a cue saved turned 30 about X, -20 about Y and 60 about Z
    /// reads 30, -20 and 60 when it is selected, not 0; typing 10 in Y keeps X and Z.
    func testATurnedCueShowsItsAnglesOnSelection() async throws {
        try await openVideoShow()
        await customStill()
        let turned = AxisAngles(x: 30, y: -20, z: 60).orientation
        await setKind(Self.still, ["orientation": turned.json])
        try await show(Self.movie, tab: "geometry")
        XCTAssertEqual(angles(of: vg), ["0", "0", "0"], "the upright movie")
        click(Self.still)
        await soon("the still shown") { self.vg.shownCue == Self.still }
        await soon("its own angles") { self.angles(of: self.vg) == ["30", "-20", "60"] }
        try typeInto(vg.rotation.fields[1], "10")
        await soon("Y at 10, X and Z kept") {
            self.orientation(of: Self.still).near(AxisAngles(x: 30, y: 10, z: 60).orientation, tolerance: 1e-9)
        }
        await soon { self.angles(of: self.vg) == ["30", "10", "60"] }
    }

    /// Flow "Rotation angle dragged": on a turned cue, a drag up Y changes its angle live with X and Z
    /// kept, one undo step; undo turns it back and the fields read the angles again.
    func testDraggingAnAngleOnATurnedCue() async throws {
        try await openVideoShow()
        await customStill()
        let turned = AxisAngles(x: 30, y: 0, z: 20).orientation
        await setKind(Self.still, ["orientation": turned.json])
        try await show(Self.still, tab: "geometry")
        await soon { self.angles(of: self.vg) == ["30", "0", "20"] }
        let y = vg.rotation.fields[1]
        y.pressForTest()
        y.moveForTest(up: 50)
        XCTAssertEqual(angles(of: vg), ["30", "11", "20"], "live, during the drag")
        await soon("live on the cue") {
            self.orientation(of: Self.still).near(AxisAngles(x: 30, y: 11, z: 20).orientation, tolerance: 1e-9)
        }
        y.moveForTest(up: 100)
        y.releaseForTest(up: 100)
        await soon("Y at 22") {
            self.orientation(of: Self.still).near(AxisAngles(x: 30, y: 22, z: 20).orientation, tolerance: 1e-9)
        }
        await soon { self.angles(of: self.vg) == ["30", "22", "20"] }
        _ = await store.undo()
        await soon("one undo step") { self.orientation(of: Self.still).near(turned, tolerance: 1e-9) }
        await soon("the fields read it again") { self.angles(of: self.vg) == ["30", "0", "20"] }
    }

    /// Flow "Fade rotation fields": a Fade's X, Y and Z fields read its own orientation's angles (where
    /// it turns its target to), and a typed angle keeps the other two.
    func testTheFadesRotationFieldsReadItsAngles() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 1)
        XCTAssertEqual(angles(fg.rotation), ["0", "0", "0"])
        await setKind(id, ["geometry": .object(["orientation": AxisAngles(x: 0, y: 40, z: -30).orientation.json])])
        await soon("its angles") { self.angles(self.fg.rotation) == ["0", "40", "-30"] }
        try typeInto(fg.rotation.fields[0], "15")
        await soon("X at 15, Y and Z kept") {
            self.fadeGeometry(id).orientation.near(AxisAngles(x: 15, y: 40, z: -30).orientation, tolerance: 1e-9)
        }
        await soon { self.angles(self.fg.rotation) == ["15", "40", "-30"] }
    }

    /// Flow "Video rotation reset": a turned cue's rotation reset makes it upright (the box 0, the
    /// other rows unchanged); one undo turns it back.
    func testVideoRotationReset() async throws {
        try await openVideoShow()
        await customStill()
        let turned = Orientation.about(.x, 30).then(.about(.z, 20))
        await setKind(Self.still, ["orientation": turned.json])
        try await show(Self.still, tab: "geometry")
        XCTAssertEqual(angles(of: vg), ["30", "0", "20"], "its angles")
        press(vg.rotationReset)
        await soon("upright") { self.orientation(of: Self.still).isUpright }
        await soon { self.angles(of: self.vg) == ["0", "0", "0"] }
        XCTAssertEqual(pair(Self.still, "scale"), CGPoint(x: 3, y: 3), "other rows unchanged")
        XCTAssertTrue(vg.thumbnail.geometry.orientation.isUpright)
        _ = await store.undo()
        await soon("turned again") { self.orientation(of: Self.still).near(turned) }
        await soon("the fields read it again") { self.angles(of: self.vg) == ["30", "0", "20"] }
    }

    /// Flow "Orientation survives": turned about X, Y and Z, saved, closed and opened again: the
    /// same turn in the tab, the preview and on the stage; a second turn goes on from it.
    func testOrientationSurvives() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        for (i, points) in [(0, 50), (1, -80), (2, 120)] {
            vg.rotation.fields[i].dragForTest(points: [CGFloat(points)])
        }
        let turned = Orientation.about(.x, 11).then(.about(.y, -17.6)).then(.about(.z, 26.4))
        await soon("turned") { self.orientation(of: Self.still).near(turned, tolerance: 1e-3) }
        let saved = orientation(of: Self.still)
        let written = await app.saveWorkspace(store)
        XCTAssertTrue(written)
        let copy = engine.folder.appendingPathComponent("reopened-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: folder, to: copy)
        let reopened = Rig(
            engine: engine, workspace: try await engine.open(path: copy.appendingPathComponent("Video.openlab").path))
        let connected = await reopened.connect()
        XCTAssertTrue(connected)
        let there = Orientation(json: reopened.store.model?.cue(Self.still)?.raw["kind"]?["orientation"])
        XCTAssertEqual(there, saved, "exactly as saved")
        reopened.client.stop()
        XCTAssertEqual(vg.thumbnail.geometry.orientation, saved)
        vg.rotation.fields[2].dragForTest(points: [50])
        await soon("on from it") { self.orientation(of: Self.still).near(saved.then(.about(.z, 11)), tolerance: 1e-3) }
    }

    // MARK: Opacity

    /// Flow "Opacity edit while playing": typed 40 % while the cue plays, the stage is at 40 % within a
    /// frame, the preview at full strength, the cue playing on.
    func testOpacityEditWhilePlaying() async throws {
        try await openVideoShow()
        try await show(Self.still, tab: "geometry")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        let full = try await red()
        await soon { self.vg.thumbnail.image != nil }
        let preview = try previewColours(vg.thumbnail, [[0.25, 0.4]])
        try typeInto(vg.opacityField, "40")
        await soon("40 %") { self.kind(Self.still)?["opacity"]?.doubleValue == 0.4 }
        try await play(0.05)
        let dimmed = try await red()
        XCTAssertEqual(Double(dimmed) / Double(full), 0.4, accuracy: 0.03)
        XCTAssertEqual(try previewColours(vg.thumbnail, [[0.25, 0.4]]), preview)
        XCTAssertEqual(store.cueStates[Self.still]?.state, .running)
    }

    /// Flow "Opacity and reset" (amended: whole percents for a Video cue too): 25 then the reset is
    /// 100 %; 12.5 is taken as 13 % on a Video cue and on a Fade.
    func testOpacityAndReset() async throws {
        try await openVideoShow()
        try await show(Self.still, tab: "geometry")
        try typeInto(vg.opacityField, "25")
        await soon("25") { self.kind(Self.still)?["opacity"]?.doubleValue == 0.25 }
        press(vg.opacityReset)
        await soon("100") { self.kind(Self.still)?["opacity"]?.doubleValue == 1 }
        try typeInto(vg.opacityField, "12.5")
        await soon("13") { self.kind(Self.still)?["opacity"]?.doubleValue == 0.13 }
        let id = try await fade(on: Self.still, seconds: 1)
        try typeInto(fg.opacityField, "12.5")
        await soon("13 on a Fade") { self.fadeGeometry(id).opacity == 0.13 }
    }

    // MARK: Fades

    /// Flow "Tick boxes decide what fades": only opacity ticked (to 0), translation typed but
    /// unticked: the picture fades out where it is; then the other way round: it moves at full
    /// strength. Ticked rows' boxes stand out, unticked stay editable.
    func testTickBoxesDecideWhatFades() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 0.5)
        tick(fg.opacityCheck)
        try typeInto(fg.opacityField, "0")
        try typeInto(fg.xField, "300")
        await soon("typed") { self.fadeGeometry(id).translation.x == 300 && self.fadeGeometry(id).opacity == 0 }
        XCTAssertEqual(fg.opacityField.backgroundColor, FadeGeometryPanel.tickedFill)
        XCTAssertNotEqual(fg.xField.backgroundColor, FadeGeometryPanel.tickedFill)
        XCTAssertTrue(fg.xField.isEnabled, "unticked stays editable")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.8)
        var seen = await stageColours([CGPoint(x: 700, y: 450)])
        XCTAssertEqual(seen, ["black"], "faded out where it was")
        try await perform(.stopSelected, on: Self.still)
        tick(fg.opacityCheck, false)
        tick(fg.translationCheck)
        await soon { !self.fadeGeometry(id).fadeOpacity && self.fadeGeometry(id).fadeTranslation }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.8)
        seen = await stageColours([CGPoint(x: 1000, y: 450), CGPoint(x: 600, y: 450)])
        XCTAssertEqual(seen, ["red", "black"], "moved 300 right at full strength")
    }

    /// Flow "Translation, scale, rotation fade": all four ticked (x 300, scale 2, 90 about Z, 50 %):
    /// at the end the target is there, still playing (stop flag off).
    func testTranslationScaleRotationFade() async throws {
        try await openVideoShow()
        await customStill(scale: 1)
        let id = try await fade(on: Self.still, seconds: 0.5)
        for c in fg.checks { tick(c) }
        try typeInto(fg.xField, "300")
        try typeInto(fg.scaleXField, "2")
        try typeInto(fg.opacityField, "50")
        fg.rotationTypePopup.selectItem(at: 3)
        fire(fg.rotationTypePopup)
        await soon("Z") { self.fadeGeometry(id).rotationType == "z" }
        try typeInto(fg.rotationField, "90")
        await soon("set") { self.fadeGeometry(id).rotation == 90 && self.fadeGeometry(id).scale.x == 2 }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.8)
        // 576 x 320 turned up, centred at 1260, 540: green above the middle, blue below; half red.
        let c = await colours(Self.stage, [[1210.0 / 1920, 300.0 / 1080], [1310.0 / 1920, 780.0 / 1080]])
        let half = 100...160
        XCTAssertTrue(c.count == 2 && half.contains(Int(c[0][1])) && c[0][0] < 40, "green at half strength above: \(c)")
        XCTAssertTrue(c.count == 2 && half.contains(Int(c[1][2])) && c[1][0] < 40, "blue at half strength below: \(c)")
        XCTAssertEqual(store.cueStates[Self.still]?.state, .running, "the target plays on")
    }

    /// Flow "Stop target when done": ticked, the target stops at the Fade's end and leaves the
    /// stage; unticked it plays on. The box sits at the left column's foot.
    func testStopTargetWhenDone() async throws {
        try await openVideoShow()
        let id = try await fade(on: Self.still, seconds: 0.3)
        tick(fg.opacityCheck)
        try typeInto(fg.opacityField, "50")
        tick(fg.stopCheck)
        await soon("stop flag") { self.kind(id)?["stop_target_when_done"] == .bool(true) }
        XCTAssertLessThan(try frameInTab(fg.stopCheck).maxX, GeometryControls.leftWidth)
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.8)
        await soon("stopped") { self.store.cueStates[Self.still]?.state != .running }
        let gone = try await red()
        XCTAssertEqual(gone, 0, "gone from the stage")
        tick(fg.stopCheck, false)
        await soon { self.kind(id)?["stop_target_when_done"] == .bool(false) }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.8)
        XCTAssertEqual(store.cueStates[Self.still]?.state, .running, "unticked: plays on")
    }

    /// Flow "Fade rotation, 3D orientation": the Y button dragged to 150 degrees, run on a playing
    /// custom target: it ends turned 150 about Y (mirrored, foreshortened); a typed 270 about Y is
    /// reached the short way (as 90 the other way: edge on).
    func testFadeRotation3DOrientation() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 0.5)
        tick(fg.rotationCheck)
        fg.rotation.fields[1].dragForTest(points: [300, 681.82])
        await soon("150 about Y") { self.fadeGeometry(id).orientation.near(.about(.y, 150), tolerance: 1e-3) }
        // Y reads within -90 to 90: the same turn read as its other three angles.
        await soon("read back") { self.angles(self.fg.rotation) == ["180", "30", "180"] }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.8)
        // Turned past 90: its back to the audience, red on the right.
        var seen = await stageColours([CGPoint(x: 1100, y: 450), CGPoint(x: 820, y: 450)])
        XCTAssertEqual(seen, ["red", "green"], "\(seen)")
        try await perform(.stopSelected, on: Self.still)
        await setKind(id, ["geometry": .object(["orientation": Orientation.about(.y, 270).json])])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.8)
        seen = await stageColours([CGPoint(x: 700, y: 450), CGPoint(x: 1220, y: 450)])
        XCTAssertEqual(seen, ["black", "black"], "edge on")
    }

    /// Flow "Fade rotation, single axis": X 360 is a full turn that ends upright (upside down half
    /// way); Z -90 turns it flat clockwise. The pop-up names the axis.
    func testFadeRotationSingleAxis() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 1)
        tick(fg.rotationCheck)
        fg.rotationTypePopup.selectItem(at: 1)
        fire(fg.rotationTypePopup)
        await soon("X") { self.fadeGeometry(id).rotationType == "x" }
        XCTAssertEqual(fg.rotationTypePopup.titleOfSelectedItem, loc("inspector.fadeGeometry.rotationType.x"))
        XCTAssertFalse(fg.rotationField.isHidden, "one degrees box")
        XCTAssertTrue(fg.rotation.row.isHidden)
        try typeInto(fg.rotationField, "360")
        await soon { self.fadeGeometry(id).rotation == 360 }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        let go = try await performAt(id)
        try await play(go + 0.5)
        var seen = await stageColours([CGPoint(x: 700, y: 650)])
        XCTAssertEqual(seen, ["red"], "upside down half way: red at the bottom")
        try await play(0.8)
        seen = await stageColours([CGPoint(x: 700, y: 450)])
        XCTAssertEqual(seen, ["red"], "upright at the end")
        try await perform(.stopSelected, on: Self.still)
        await setKind(id, ["geometry": .object(["rotation_type": .string("z"), "rotation": .double(-90)])])
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(1.3)
        seen = await stageColours([CGPoint(x: 1050, y: 300), CGPoint(x: 870, y: 780)])
        XCTAssertEqual(seen, ["red", "yellow"], "turned clockwise: its left end at the top")
    }

    /// Starts `id` and gives the seconds already played past it (0: it starts now).
    func performAt(_ id: ModelID) async throws -> Double {
        try await perform(.startSelected, on: id)
        return 0
    }

    /// Flow "Rotation unticked": a turn typed but unticked never changes the target's own turn while
    /// the other ticked values fade; the preview shows the target's own turn.
    func testRotationUnticked() async throws {
        try await openVideoShow()
        await customStill()
        let own = Orientation.about(.z, 30)
        await setKind(Self.still, ["orientation": own.json])
        let id = try await fade(on: Self.still, seconds: 0.3)
        tick(fg.opacityCheck)
        try typeInto(fg.opacityField, "50")
        fg.rotation.fields[1].dragForTest(points: [400])
        await soon("typed, unticked") {
            !self.fadeGeometry(id).orientation.isUpright && !self.fadeGeometry(id).fadeRotation
        }
        XCTAssertTrue(fg.thumbnail.geometry.orientation.near(own), "the preview: the target's own turn")
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        let before = await colours(Self.stage, [[0.4, 0.42], [0.62, 0.62]])
        try await perform(.startSelected, on: id)
        try await play(0.6)
        let after = await colours(Self.stage, [[0.4, 0.42], [0.62, 0.62]])
        XCTAssertEqual(named(after).map { $0 == "black" }, named(before).map { $0 == "black" }, "the same place")
        XCTAssertTrue(orientation(of: Self.still).near(own))
    }

    /// Flow "Relative fade": opacity 90 %, x 100, scale 0.9, 30 about Z, relative, on a target at
    /// 100 %, 0, 1, upright: the preview shows one run's result; run twice the target is at x 200 on
    /// the stage. The tab shows the relative form.
    func testRelativeFade() async throws {
        try await openVideoShow()
        await customStill(scale: 1)
        let id = try await fade(on: Self.still, seconds: 0.2)
        for c in fg.checks { tick(c) }
        fg.modePopup.selectItem(at: 1)
        fire(fg.modePopup)
        await soon("relative") { self.kind(id)?["mode"]?.stringValue == "relative" }
        try typeInto(fg.opacityField, "90")
        try typeInto(fg.xField, "100")
        try typeInto(fg.scaleXField, "0.9")
        try typeInto(fg.rotation.fields[2], "30")
        await soon("set") {
            self.fadeGeometry(id).orientation.near(.about(.z, 30)) && self.fadeGeometry(id).scale.x == 0.9
        }
        let p = fg.thumbnail.geometry
        XCTAssertEqual(p.opacity, 0.9, accuracy: 1e-9)
        XCTAssertEqual(p.translation.x, 100)
        XCTAssertEqual(p.scale.x, 0.9, accuracy: 1e-9)
        XCTAssertTrue(p.orientation.near(.about(.z, 30)))
        XCTAssertEqual(fg.modePopup.titleOfSelectedItem, loc("fade.mode.relative"))
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        for _ in 0..<2 {
            try await perform(.startSelected, on: id)
            try await play(0.5)
        }
        // Moved 200 right, turned 60: its middle at 1160, 540 is still picture; at 960 black.
        let seen = await stageColours([CGPoint(x: 1160, y: 540), CGPoint(x: 900, y: 540)])
        XCTAssertEqual(seen.map { $0 != "black" }, [true, false], "\(seen)")
    }

    /// Flow "Set Geometry from Target" (amended: no target does nothing): the Fade's opacity,
    /// translation, scale and turn become the target's stored ones, ticks as before, one undo step.
    func testSetGeometryFromTarget() async throws {
        try await openVideoShow()
        await customStill(scale: 1.5)
        let turn = Orientation.about(.y, 25)
        await setKind(
            Self.still,
            [
                "opacity": .double(0.6), "translation": VideoGeometry.pairJSON(CGPoint(x: -200, y: 150)),
                "orientation": turn.json,
            ])
        let id = try await fade(on: Self.still, seconds: 1)
        tick(fg.scaleCheck)
        await soon { self.fadeGeometry(id).fadeScale }
        press(fg.setFromTargetButton)
        await soon("taken") { self.fadeGeometry(id).opacity == 0.6 }
        let v = fadeGeometry(id)
        XCTAssertEqual(v.translation, CGPoint(x: -200, y: 150))
        XCTAssertEqual(v.scale, CGPoint(x: 1.5, y: 1.5))
        XCTAssertTrue(v.orientation.near(turn))
        XCTAssertEqual([v.fadeOpacity, v.fadeTranslation, v.fadeScale, v.fadeRotation], [false, false, true, false])
        await soon("the rotation fields read the target's angles") {
            self.angles(self.fg.rotation) == ["0", "25", "0"]
        }
        _ = await store.undo()
        await soon("one undo") { self.fadeGeometry(id).opacity == 1 && self.fadeGeometry(id).translation == .zero }
        XCTAssertTrue(fadeGeometry(id).orientation.isUpright)
        await soon("and read upright again") { self.angles(self.fg.rotation) == ["0", "0", "0"] }
        // No target: nothing.
        guard case .success = await store.send(command: .setProperty(id, .target(nil))) else { return XCTFail("clear") }
        await soon { self.fg.thumbnail.plain }
        let before = kind(id)
        press(fg.setFromTargetButton)
        await sync()
        XCTAssertEqual(kind(id), before)
    }

    /// Flow "Resets on a Fade": each row's reset returns it to its default; its tick and the other
    /// rows stay.
    func testResetsOnAFade() async throws {
        try await openVideoShow()
        let id = try await fade(on: Self.still, seconds: 1)
        tick(fg.opacityCheck)
        try typeInto(fg.opacityField, "40")
        try typeInto(fg.xField, "120")
        try typeInto(fg.scaleXField, "2")
        fg.rotation.fields[0].dragForTest(points: [100])
        await soon("set") { self.fadeGeometry(id).scale.x == 2 && !self.fadeGeometry(id).orientation.isUpright }
        press(fg.opacityReset)
        await soon("opacity") { self.fadeGeometry(id).opacity == 1 }
        XCTAssertTrue(fadeGeometry(id).fadeOpacity, "its tick stays")
        XCTAssertEqual(fadeGeometry(id).translation.x, 120, "others stay")
        press(fg.positionReset)
        await soon("translation") { self.fadeGeometry(id).translation == .zero }
        press(fg.scaleReset)
        await soon("scale") { self.fadeGeometry(id).scale == CGPoint(x: 1, y: 1) }
        press(fg.rotationReset)
        await soon("rotation") { self.fadeGeometry(id).orientation.isUpright && self.fadeGeometry(id).rotation == 0 }
    }

    /// Flow "Fade preview shows the target's picture" (amended: a fill-stage target is drawn with the
    /// Fade's transform, no note): the target's still where the Fade leaves it, ticked values only,
    /// never a flat box; opacity 0 ticked does not dim it.
    func testFadePreviewShowsTheTargetsPicture() async throws {
        try await openVideoShow()
        let id = try await fade(on: Self.still, seconds: 1)
        await soon("the target's still is read") { self.fg.thumbnail.image != nil }
        let points = [[0.25, 0.4], [0.75, 0.8]]
        let full = try previewColours(fg.thumbnail, points)
        XCTAssertEqual(dominant(full), ["red", "yellow"], "the picture, not a box")
        tick(fg.opacityCheck)
        try typeInto(fg.opacityField, "0")
        await soon { self.fadeGeometry(id).fadeOpacity && self.fadeGeometry(id).opacity == 0 }
        XCTAssertEqual(try previewColours(fg.thumbnail, points), full, "not dimmed")
        tick(fg.translationCheck)
        try typeInto(fg.xField, "500")
        await soon { self.fg.thumbnail.geometry.translation.x == 500 }
        XCTAssertFalse(fg.thumbnail.geometry.fillStage, "a fill-stage target drawn with the Fade's transform")
    }

    /// Flow "Fade preview follows edits": scale 0.5 halves the picture at once; unticked it is the
    /// target's own size again, the 0.5 kept; relative redraws from the target's values.
    func testFadePreviewFollowsEdits() async throws {
        try await openVideoShow()
        await customStill(scale: 2)
        let id = try await fade(on: Self.still, seconds: 1)
        tick(fg.scaleCheck)
        try typeInto(fg.scaleXField, "0.5")
        await soon("halved") { self.fg.thumbnail.geometry.scale == CGPoint(x: 0.5, y: 0.5) }
        tick(fg.scaleCheck, false)
        await soon("the target's own") { self.fg.thumbnail.geometry.scale == CGPoint(x: 2, y: 2) }
        XCTAssertEqual(fadeGeometry(id).scale.x, 0.5, "kept")
        tick(fg.scaleCheck)
        fg.modePopup.selectItem(at: 1)
        fire(fg.modePopup)
        await soon("relative: times the target's") { self.fg.thumbnail.geometry.scale == CGPoint(x: 1, y: 1) }
    }

    /// Flow "Fade with no target or a wrong one" (amended: plain preview): no target, the tab shows,
    /// editable, the preview plain; aimed at an Audio cue the tab goes; back at the Video cue it
    /// returns with its values.
    func testFadeWithNoTargetOrAWrongOne() async throws {
        try await openVideoShow()
        let id = try await fade(on: Self.still, seconds: 1)
        tick(fg.translationCheck)
        try typeInto(fg.xField, "77")
        await soon { self.fadeGeometry(id).translation.x == 77 }
        guard case .success = await store.send(command: .setProperty(id, .target(nil))) else { return XCTFail("clear") }
        await soon("plain") { self.fg.thumbnail.plain }
        XCTAssertTrue(tabs().contains("fadeGeometry"))
        XCTAssertTrue(fg.xField.isEnabled, "editable")
        let sound = await wc.editor.add(.audio)
        let audio = try XCTUnwrap(sound)
        guard case .success = await store.send(command: .setProperty(id, .target(audio))) else { return XCTFail("aim") }
        click(id)
        await soon("the tab goes") { !self.tabs().contains("fadeGeometry") }
        guard case .success = await store.send(command: .setProperty(id, .target(Self.still))) else {
            return XCTFail("aim")
        }
        await soon("back") { self.tabs().contains("fadeGeometry") }
        try await show(id, tab: "fadeGeometry")
        XCTAssertEqual(fg.xField.stringValue, "77")
        XCTAssertFalse(fg.thumbnail.plain)
    }

    /// Flow "Editing while it fades": the target's opacity typed while a Fade moves it and its
    /// position: the edit holds, the Fade is over at once without stopping the target, and the
    /// position goes on fading.
    func testEditingWhileItFades() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 2)
        tick(fg.opacityCheck)
        try typeInto(fg.opacityField, "0")
        tick(fg.translationCheck)
        try typeInto(fg.xField, "400")
        await soon { self.fadeGeometry(id).translation.x == 400 }
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        try await perform(.startSelected, on: id)
        try await play(0.5)
        try await show(Self.still, tab: "geometry")
        try typeInto(vg.opacityField, "80")
        await soon("held") { self.kind(Self.still)?["opacity"]?.doubleValue == 0.8 }
        try await play(0.1)
        await soon("the Fade is over") { self.store.cueStates[id]?.state != .running }
        XCTAssertEqual(store.cueStates[Self.still]?.state, .running)
        let early = await stageColours([CGPoint(x: 1600, y: 450)])
        try await play(1.6)
        let late = await stageColours([CGPoint(x: 1600, y: 450)])
        XCTAssertEqual([early, late].map { $0 == ["black"] }, [true, false], "still moving right: \(early) \(late)")
    }

    // MARK: Size, Show Mode, appearance

    /// Flow "Narrow inspector": at the least window width the preview shrinks, then goes; the left
    /// and middle columns never overlap, clip or leave the tab; widening brings the preview back.
    func testNarrowInspector() async throws {
        try await openVideoShow()
        let window = try XCTUnwrap(wc.window)
        let wide = window.frame
        await customStill()
        for (cue, tab) in [(Self.still, "geometry")] {
            try await show(cue, tab: tab)
            window.setFrame(NSRect(x: wide.minX, y: wide.minY, width: 800, height: wide.height), display: true)
            window.layoutIfNeeded()
            let t = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
            let scroll = try XCTUnwrap(vg.scroll)
            XCTAssertTrue(t.bounds.insetBy(dx: -0.5, dy: -0.5).contains(try frameInTab(scroll)))
            if !vg.thumbnail.isHidden {
                XCTAssertGreaterThanOrEqual(vg.thumbnail.frame.width, GeometryControls.thumbnailLeast - 0.5)
                XCTAssertGreaterThanOrEqual(try frameInTab(vg.thumbnail).minX, try frameInTab(scroll).maxX - 0.5)
            }
            for f in vg.rotation.fields {
                let r = f.convert(f.bounds, to: f.window?.contentView)
                XCTAssertGreaterThan(r.width, 20, "not squeezed")
            }
            window.setFrame(wide, display: true)
            window.layoutIfNeeded()
            XCTAssertFalse(vg.thumbnail.isHidden, "back when wide")
        }
        _ = try await fade(on: Self.still, seconds: 1)
        window.setFrame(NSRect(x: wide.minX, y: wide.minY, width: 800, height: wide.height), display: true)
        window.layoutIfNeeded()
        let t = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
        for c in [fg.modeSwitch, fg.stopCheck, fg.previewButton] as [NSView] {
            XCTAssertTrue(t.bounds.insetBy(dx: -0.5, dy: -0.5).contains(try frameInTab(c)), c.accessibilityIdentifier())
        }
        window.setFrame(wide, display: true)
    }

    /// Flow "Least height": the inspector at its least height, the Fade's tab: it scrolls, a focused
    /// field scrolls into view, the foot's controls stay inside the tab.
    func testLeastHeight() async throws {
        try await openVideoShow()
        let window = try XCTUnwrap(wc.window)
        let wide = window.frame
        _ = try await fade(on: Self.still, seconds: 1)
        window.setFrame(NSRect(x: wide.minX, y: wide.minY, width: wide.width, height: 500), display: true)
        wc.inspectorHeightConstraint?.constant = WorkspaceWindowController.minInspectorHeight
        window.layoutIfNeeded()
        XCTAssertEqual(
            wc.inspector.view.frame.height, WorkspaceWindowController.minInspectorHeight, accuracy: 0.5,
            "the Fade tab's rows do not hold the inspector open")
        let t = try XCTUnwrap(wc.inspector.tabView.selectedTabViewItem?.view)
        for c in [fg.stopCheck, fg.modePopup, fg.previewButton] as [NSView] {
            let r = try frameInTab(c)
            XCTAssertTrue(
                t.bounds.insetBy(dx: -0.5, dy: -0.5).intersects(r), "\(c.accessibilityIdentifier()) reachable")
        }
        XCTAssertTrue(window.makeFirstResponder(fg.rotationTypePopup) || window.makeFirstResponder(fg.scaleYField))
        XCTAssertTrue(window.makeFirstResponder(fg.scaleYField))
        let field = try frameInTab(fg.scaleYField)
        XCTAssertTrue(t.bounds.insetBy(dx: -0.5, dy: -0.5).contains(field), "scrolled into view: \(field)")
        window.setFrame(wide, display: true)
    }

    /// Flow "Show Mode": every box, tick, button and pop-up off on both tabs, a drag or scroll on the
    /// preview changes nothing, the preview still draws the picture; leaving Show Mode re-enables
    /// them.
    func testShowMode() async throws {
        try await openVideoShow()
        await customStill()
        try await show(Self.still, tab: "geometry")
        await soon { self.vg.thumbnail.image != nil }
        wc.setShowMode(true)
        await soon { self.store.showMode }
        XCTAssertTrue(vg.controls.allSatisfy { !$0.isEnabled })
        XCTAssertTrue(vg.rotation.fields.allSatisfy { !$0.isEnabled })
        XCTAssertFalse(vg.thumbnail.canDrag)
        let before = kind(Self.still)
        vg.thumbnail.scale(byLines: -5)
        vg.rotation.fields[2].dragForTest(points: [100])
        await sync()
        XCTAssertEqual(kind(Self.still), before, "nothing changes")
        XCTAssertNotNil(vg.thumbnail.image, "the preview still draws the picture")
        wc.setShowMode(false)
        await soon { !self.store.showMode }
        await soon("on again") { self.vg.controls.allSatisfy(\.isEnabled) }
        _ = try await fade(on: Self.still, seconds: 1)
        wc.setShowMode(true)
        await soon { self.store.showMode }
        XCTAssertTrue((fg.checks + fg.numberFields).allSatisfy { !$0.isEnabled })
        XCTAssertTrue(
            [fg.modeSwitch, fg.setFromTargetButton, fg.rotationTypePopup, fg.modePopup].allSatisfy { !$0.isEnabled })
        wc.setShowMode(false)
        await soon("on again") { self.fg.checks.allSatisfy(\.isEnabled) }
    }

    /// Flow "Light and dark": the labels follow the appearance; the preview's stage and picture are
    /// the same in both.
    func testLightAndDark() async throws {
        try await openVideoShow()
        try await show(Self.still, tab: "geometry")
        await soon { self.vg.thumbnail.image != nil }
        let window = try XCTUnwrap(wc.window)
        let points = [[0.25, 0.4], [0.5, 0.05], [0.75, 0.8]]
        window.appearance = NSAppearance(named: .darkAqua)
        let dark = try previewColours(vg.thumbnail, points)
        window.appearance = NSAppearance(named: .aqua)
        let light = try previewColours(vg.thumbnail, points)
        XCTAssertEqual(dark, light, "the preview is not tinted by the appearance")
        XCTAssertEqual(vg.opacityField.effectiveAppearance.name, .aqua, "the boxes follow it")
        window.appearance = nil
    }
}

extension GeometryField {
    private func mouse(_ type: NSEvent.EventType, up points: CGFloat) -> NSEvent {
        NSEvent.mouseEvent(
            with: type, location: NSPoint(x: 10, y: 300 + points), modifierFlags: [], timestamp: 0,
            windowNumber: window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
    }

    /// A press on the field and moves of `points` up from it, as the mouse sends them.
    func pressForTest() { mouseDown(with: mouse(.leftMouseDown, up: 0)) }
    func moveForTest(up points: CGFloat) { mouseDragged(with: mouse(.leftMouseDragged, up: points)) }
    func releaseForTest(up points: CGFloat = 0) { mouseUp(with: mouse(.leftMouseUp, up: points)) }

    /// A whole drag: the press, a move to each of `points` (up from the press), the release.
    func dragForTest(points: [CGFloat]) {
        pressForTest()
        for p in points { moveForTest(up: p) }
        releaseForTest(up: points.last ?? 0)
    }
}

/// Dragging up and down on the Geometry tabs' number fields.
extension VideoCueTests {
    private func customStillShown() async throws {
        try await openVideoShow()
        await customStill(scale: 1)
        try await show(Self.still, tab: "geometry")
    }

    /// Flow "Drag a field": up raises the value live (the model, the preview and the stage hold it
    /// while the button is down), down lowers it, the release is one undo step.
    func testDraggingAPositionFieldChangesItLiveAsOneUndoStep() async throws {
        try await customStillShown()
        try await perform(.startSelected, on: Self.still)
        try await play(0.3)
        vg.xField.pressForTest()
        vg.xField.moveForTest(up: 20)
        await soon("live: 20") { self.pair(Self.still, "translation")?.x == 20 }
        XCTAssertEqual(vg.xField.stringValue, "20")
        XCTAssertTrue(vg.xField.isScrubbing)
        XCTAssertEqual(vg.thumbnail.geometry.translation.x, 20, "the preview follows")
        vg.xField.moveForTest(up: 35)
        await soon("live: 35") { self.pair(Self.still, "translation")?.x == 35 }
        try await play(0.1)
        vg.xField.releaseForTest(up: 35)
        XCTAssertFalse(vg.xField.isScrubbing)
        _ = await store.undo()
        await soon("one undo step: back to 0") { self.pair(Self.still, "translation")?.x == 0 }
        // Down lowers it.
        vg.xField.dragForTest(points: [-10, -45])
        await soon("down") { self.pair(Self.still, "translation")?.x == -45 }
        XCTAssertEqual(store.cueStates[Self.still]?.state, .running, "the cue plays on")
    }

    /// Flow "Drag each kind of field": Y, anchor, crop, opacity and scale all take a drag, each
    /// one undo step; scale moves a hundredth a point.
    func testEachNumberFieldTakesADrag() async throws {
        try await customStillShown()
        vg.yField.dragForTest(points: [12])
        await soon("y") { self.pair(Self.still, "translation") == CGPoint(x: 0, y: 12) }
        vg.anchorXField.dragForTest(points: [7])
        await soon("anchor") { self.pair(Self.still, "anchor")?.x == 7 }
        vg.cropFields[2].dragForTest(points: [30])
        await soon("crop left") { self.kind(Self.still)?["crop"]?["left"]?.doubleValue == 30 }
        vg.opacityField.dragForTest(points: [-40])
        await soon("opacity 60") { self.kind(Self.still)?["opacity"]?.doubleValue == 0.6 }
        XCTAssertEqual(vg.opacityField.stringValue, "60")
        vg.scaleXField.dragForTest(points: [50])
        await soon("scale 1.5") { self.pair(Self.still, "scale") == CGPoint(x: 1.5, y: 1.5) }
        _ = await store.undo()
        await soon("scale undone in one step") { self.pair(Self.still, "scale") == CGPoint(x: 1, y: 1) }
        _ = await store.undo()
        await soon("opacity undone in one step") { self.kind(Self.still)?["opacity"]?.doubleValue == 1 }
        _ = await store.undo()
        await soon("crop undone in one step") { (self.kind(Self.still)?["crop"]?["left"]?.doubleValue ?? 0) == 0 }
        _ = await store.undo()
        await soon("anchor undone in one step") { self.pair(Self.still, "anchor")?.x == 0 }
        XCTAssertEqual(pair(Self.still, "translation"), CGPoint(x: 0, y: 12), "the earlier edit stays")
    }

    /// A drag on Opacity stores whole percents, as typing does.
    func testAnOpacityDragStoresWholePercents() async throws {
        try await customStillShown()
        vg.opacityField.dragForTest(points: [-40.4])
        await soon("60 %") { self.kind(Self.still)?["opacity"]?.doubleValue == 0.6 }
        XCTAssertEqual(vg.opacityField.stringValue, "60")
    }

    /// Flow "Click without dragging": the field takes the typing as before, nothing is sent.
    func testAClickOnAFieldStillEditsItsText() async throws {
        try await customStillShown()
        let before = kind(Self.still)
        vg.yField.dragForTest(points: [])
        XCTAssertNotNil(vg.yField.currentEditor(), "the text is being edited")
        // A press that stays within the slop is a click too.
        vg.xField.dragForTest(points: [2])
        XCTAssertNotNil(vg.xField.currentEditor())
        XCTAssertFalse(vg.xField.isScrubbing)
        await sync()
        XCTAssertEqual(kind(Self.still), before, "a click sends nothing")
        try typeInto(vg.xField, "80")
        await soon("typed") { self.pair(Self.still, "translation")?.x == 80 }
    }

    /// Flow "Scale with the lock": dragging one scale field moves both; unlocked, only its own.
    func testDraggingScaleWithTheLockMovesBoth() async throws {
        try await customStillShown()
        vg.scaleYField.dragForTest(points: [100])
        await soon("both 2") { self.pair(Self.still, "scale") == CGPoint(x: 2, y: 2) }
        XCTAssertEqual(vg.scaleXField.stringValue, "2")
        _ = await store.undo()
        await soon("one undo") { self.pair(Self.still, "scale") == CGPoint(x: 1, y: 1) }
        press(vg.scaleLock)
        await soon("unlocked") { self.kind(Self.still)?["scale_locked"] == .bool(false) }
        vg.scaleYField.dragForTest(points: [-50])
        await soon("only y") { self.pair(Self.still, "scale") == CGPoint(x: 1, y: 0.5) }
    }

    /// Flow "Limits": opacity stops at 0 and 100 %, a crop at 0, a position at its range.
    func testDraggingStopsAtTheLimits() async throws {
        try await customStillShown()
        vg.opacityField.dragForTest(points: [500])
        await sync()
        XCTAssertEqual(vg.opacityField.stringValue, "100", "already at 100 %: it stays")
        vg.opacityField.dragForTest(points: [-30, -500])
        await soon("opacity 0") { self.kind(Self.still)?["opacity"]?.doubleValue == 0 }
        XCTAssertEqual(vg.opacityField.stringValue, "0")
        vg.opacityField.dragForTest(points: [500])
        await soon("opacity 100") { self.kind(Self.still)?["opacity"]?.doubleValue == 1 }
        vg.cropFields[0].dragForTest(points: [-100])
        await sync()
        XCTAssertEqual(vg.cropFields[0].stringValue, "0", "a crop does not go below 0")
        vg.xField.dragForTest(points: [100_000])
        await soon("position at its end") { self.pair(Self.still, "translation")?.x == 65536 }
        vg.scaleXField.dragForTest(points: [-100_000])
        await soon("scale stops at a small positive value") {
            self.pair(Self.still, "scale")?.x == GeometryControls.scaleDragFloor
        }
    }

    /// Flow "Rotation in three fields": each of X, Y and Z takes a drag (up positive) or a typed
    /// angle, each one undo step, about its own axis; a number past the limit is refused.
    func testRotationIsThreeFields() async throws {
        try await customStillShown()
        XCTAssertEqual(vg.rotation.fields.count, 3)
        vg.rotation.fields[0].dragForTest(points: [50])
        await soon("11 about X") { self.orientation(of: Self.still).near(.about(.x, 11), tolerance: 1e-3) }
        XCTAssertEqual(vg.rotation.fields[0].stringValue, "11")
        _ = await store.undo()
        await soon("one undo") { self.orientation(of: Self.still).isUpright }
        vg.rotation.fields[1].dragForTest(points: [-100])
        await soon("-22 about Y") { self.orientation(of: Self.still).near(.about(.y, -22), tolerance: 1e-3) }
        try typeInto(vg.rotation.fields[2], "30")
        await soon("Z at 30, Y kept") {
            self.orientation(of: Self.still).near(Orientation.about(.y, -22).then(.about(.z, 30)), tolerance: 1e-3)
        }
        _ = await store.undo()
        await soon("typed turn is one step") { self.orientation(of: Self.still).near(.about(.y, -22), tolerance: 1e-3) }
        await soon("the fields read it again") { self.angles(of: self.vg) == ["0", "-22", "0"] }
        let before = orientation(of: Self.still)
        try typeInto(vg.rotation.fields[0], "1000000")
        await sync()
        XCTAssertTrue(orientation(of: Self.still).near(before), "past the limit: refused")
        XCTAssertEqual(vg.rotation.fields[0].stringValue, "0")
    }

    /// Flow "Narrow inspector": at 800 wide every number field is whole and none lies on another.
    func testNumberFieldsDoNotOverlapAtANarrowWidth() async throws {
        try await customStillShown()
        let window = try XCTUnwrap(wc.window)
        let wide = window.frame
        window.setFrame(NSRect(x: wide.minX, y: wide.minY, width: 800, height: wide.height), display: true)
        window.layoutIfNeeded()
        let fields: [NSView] =
            [vg.opacityField, vg.xField, vg.yField, vg.scaleXField, vg.scaleYField, vg.anchorXField, vg.anchorYField]
            + vg.cropFields + vg.rotation.fields
        let frames = try fields.map { try frameInTab($0) }
        for (i, a) in frames.enumerated() {
            XCTAssertGreaterThanOrEqual(a.width, 34, "field \(i) not squeezed")
            for (j, b) in frames.enumerated() where j > i {
                XCTAssertFalse(a.intersects(b), "fields \(i) and \(j) overlap: \(a) \(b)")
            }
        }
        let z = try frameInTab(vg.rotation.fields[2])
        let reset = try frameInTab(vg.rotationReset)
        XCTAssertLessThan(z.maxX, reset.minX + 0.5, "Z ends before the reset")
        window.setFrame(wide, display: true)
    }

    /// Flow "Narrow inspector", the rotation row: on the Video cue's and the Fade's Geometry tab, at
    /// the window's size and at 800 wide, each of the X, Y and Z names is drawn whole beside its
    /// field, on no field.
    func testRotationNamesAreWholeOnBothTabs() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 1)
        let window = try XCTUnwrap(wc.window)
        let wide = window.frame
        func check(_ r: AxisRotationControl, _ tab: String) throws {
            for width in [wide.width, 800] {
                window.setFrame(NSRect(x: wide.minX, y: wide.minY, width: width, height: wide.height), display: true)
                window.layoutIfNeeded()
                let names = try r.labels.map { try frameInTab($0) }
                let fields = try r.fields.map { try frameInTab($0) }
                for (i, n) in names.enumerated() {
                    XCTAssertGreaterThanOrEqual(
                        n.width, r.labels[i].intrinsicContentSize.width - 0.5, "\(tab) \(width): name \(i) whole")
                    // The name's text, without the margin a label keeps round it (its alignment rect).
                    let inset = r.labels[i].alignmentRectInsets
                    let text = NSRect(
                        x: n.minX + inset.left, y: n.minY, width: n.width - inset.left - inset.right, height: n.height)
                    for f in fields {
                        XCTAssertFalse(text.intersects(f), "\(tab) \(width): name \(i) \(text) on \(f)")
                    }
                }
            }
        }
        try check(fg.rotation, "fade")
        for c in fg.checks {
            XCTAssertGreaterThanOrEqual(try frameInTab(c).width, c.intrinsicContentSize.width - 0.5, "\(c.title) whole")
        }
        try await show(Self.still, tab: "geometry")
        try check(vg.rotation, "video")
        window.setFrame(wide, display: true)
        _ = id
    }

    /// Flow "Fade geometry fields": a Fade's opacity, position and scale fields drag too, and its X,
    /// Y and Z rotation fields take a turn.
    func testTheFadesFieldsDrag() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 1)
        fg.xField.dragForTest(points: [25])
        await soon("x") { self.fadeGeometry(id).translation.x == 25 }
        fg.opacityField.dragForTest(points: [-30, -60])
        await soon("opacity 40") { self.fadeGeometry(id).opacity == 0.4 }
        fg.scaleXField.dragForTest(points: [50])
        await soon("both scales") { self.fadeGeometry(id).scale == CGPoint(x: 1.5, y: 1.5) }
        fg.rotation.fields[2].dragForTest(points: [100])
        await soon("22 about Z") { self.fadeGeometry(id).orientation.near(.about(.z, 22), tolerance: 1e-3) }
        _ = await store.undo()
        await soon("one undo") { self.fadeGeometry(id).orientation.isUpright }
        XCTAssertEqual(fadeGeometry(id).scale, CGPoint(x: 1.5, y: 1.5), "only the drag is undone")
        fg.opacityField.dragForTest(points: [500])
        await soon("clamped at 100") { self.fadeGeometry(id).opacity == 1 }
    }
}

/// Findings from checking the Geometry fields by hand.
extension VideoCueTests {
    /// The turn about Y of a picture turned only about Y, from the stored orientation.
    private func turnAboutY(_ id: ModelID) -> Double {
        let v = orientation(of: id).rotate((0, 0, 1))
        return atan2(v.0, v.2) * 180 / .pi
    }

    /// Dragging up on Y always turns the picture further the same way, also past edge on where the
    /// fields read X and Z at 180 and Y coming back down.
    func testDraggingYUpKeepsTurningPastEdgeOn() async throws {
        try await customStillShown()
        let y = vg.rotation.fields[1]
        y.dragForTest(points: [407])
        await soon("about 89.5") { abs(self.turnAboutY(Self.still) - 89.5) < 0.6 }
        var last = turnAboutY(Self.still)
        for _ in 0..<2 {
            y.dragForTest(points: [100])
            await soon("turned on") { self.turnAboutY(Self.still) > last + 20 }
            last = turnAboutY(Self.still)
        }
        XCTAssertEqual(last, 133.5, accuracy: 1.5)
        _ = await store.undo()
        await soon("one undo step per drag") { abs(self.turnAboutY(Self.still) - 111.5) < 1.5 }
    }

    /// A refusal's line goes when the next edit is accepted.
    func testARefusalLineClearsWithTheNextAcceptedEdit() async throws {
        try await customStillShown()
        try typeInto(vg.rotation.fields[2], "abc")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.geometry.notANumber"))
        try typeInto(vg.rotation.fields[0], "30")
        await soon("X at 30") { self.orientation(of: Self.still).near(.about(.x, 30), tolerance: 1e-3) }
        XCTAssertEqual(inspector.messageLabel.stringValue, "", "gone with the accepted edit")
    }

    /// After a typed value and Return the field is not being edited, so a drag on it changes the value.
    func testADragOnAFieldRightAfterTypingChangesTheValue() async throws {
        try await customStillShown()
        try typeInto(vg.xField, "10")
        await soon("typed") { self.pair(Self.still, "translation")?.x == 10 }
        XCTAssertNil(vg.xField.currentEditor(), "Return ends the editing")
        vg.xField.dragForTest(points: [20])
        await soon("dragged from 10") { self.pair(Self.still, "translation")?.x == 30 }
        try typeInto(vg.rotation.fields[1], "20")
        await soon("angle typed") { self.orientation(of: Self.still).near(.about(.y, 20), tolerance: 1e-3) }
        XCTAssertNil(vg.rotation.fields[1].currentEditor())
    }

    /// A scale drag stops at a small positive value; one from a negative scale is not pulled up.
    func testAScaleDragStopsAboveZero() async throws {
        try await customStillShown()
        vg.scaleXField.dragForTest(points: [-300])
        await soon("stopped") { self.pair(Self.still, "scale") == CGPoint(x: 0.01, y: 0.01) }
        try typeInto(vg.scaleXField, "-2")
        await soon("typed negative") { self.pair(Self.still, "scale")?.x == -2 }
        vg.scaleXField.dragForTest(points: [-50])
        await soon("still going down") { self.pair(Self.still, "scale")?.x == -2.5 }
    }

    /// The X, Y and Z names stand clear of their fields, the same on both tabs.
    func testRotationNamesHaveTheSameGapOnBothTabs() async throws {
        try await openVideoShow()
        await customStill()
        _ = try await fade(on: Self.still, seconds: 1)
        func gaps(_ r: AxisRotationControl) throws -> [CGFloat] {
            try zip(r.labels, r.fields).map { try frameInTab($1).minX - frameInTab($0).maxX }
        }
        let fade = try gaps(fg.rotation)
        try await show(Self.still, tab: "geometry")
        let video = try gaps(vg.rotation)
        for (f, v) in zip(fade, video) {
            XCTAssertEqual(f, v, accuracy: 0.5, "fade \(fade) video \(video)")
            XCTAssertGreaterThanOrEqual(f, 2)
        }
    }

    /// A drag on a Fade's single-axis degrees box moves in tenths.
    func testTheFadesSingleAxisDragShowsOneDecimal() async throws {
        try await openVideoShow()
        await customStill()
        let id = try await fade(on: Self.still, seconds: 1)
        tick(fg.rotationCheck)
        fg.rotationTypePopup.selectItem(at: 1)
        fire(fg.rotationTypePopup)
        await soon("X") { self.fadeGeometry(id).rotationType == "x" }
        fg.rotationField.dragForTest(points: [91])
        await soon("20.0 degrees") { self.fadeGeometry(id).rotation == 20 }
        XCTAssertEqual(fg.rotationField.stringValue, "20")
        fg.rotationField.dragForTest(points: [100.5])
        await soon("tenths") { abs(self.fadeGeometry(id).rotation - 42.1) < 1e-9 || abs(self.fadeGeometry(id).rotation - 42.2) < 1e-9 }
        XCTAssertLessThanOrEqual(fg.rotationField.stringValue.split(separator: ".").last?.count ?? 0, 1)
    }
}
