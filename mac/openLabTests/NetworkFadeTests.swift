// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// A Network cue's 1D and 2D fades (CT-30; QLab 5 manual pp. 366-369) set on the Settings tab and read
/// off the network by the test's own socket, on the real engine.
extension NetworkInspectorTests {
    private var fade: NetworkFadePanel { inspector.networkFade }

    /// Gives the selected cue `message`, `seconds` and the fade `title`, sent ten times a second.
    private func makeFade(_ message: String, _ title: String, seconds: String = "1") async throws {
        try await setMessageAndWait(message)
        try typeDuration(seconds)
        await assertEventually { self.inspector.networkRatePopup.isEnabled }
        choose(inspector.networkRatePopup, String(format: loc("inspector.network.rate"), 10))
        choose(inspector.networkFadePopup, loc(title))
        await assertEventually("the cue holds the fade") {
            self.kind?["fps"]?.doubleValue == 10 && self.kind?["fade_type"]?.stringValue != "none"
        }
    }

    /// Fires the cue and returns every message it sends, up to `count`.
    private func fire(_ count: Int = 11) async throws -> [String] {
        click(net)
        await assertEventually { self.store.engineHeads[self.list] == self.net }
        try go()
        var got: [String] = []
        _ = await eventually {
            try? await self.engine.advance(seconds: 0.1)
            while let m = self.one.receiveMessage() { got.append(m) }
            return got.count >= count
        }
        let silent = try await quiet()
        XCTAssertTrue(silent, "nothing after the last: \(got)")
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        return got
    }

    /// The floats of `/x f:1 f:2`, one row a message.
    private func floats(_ messages: [String]) -> [[Double]] {
        messages.map { m in m.split(separator: " ").compactMap { $0.hasPrefix("f:") ? Double($0.dropFirst(2)) : nil } }
    }

    private func typeValue(_ text: String, in field: NSTextField) throws {
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
        field.currentEditor()?.selectAll(nil)
        try type(text)
        try tab()
    }

    private func mouse(_ type: NSEvent.EventType, _ view: NSView, _ p: NSPoint, clicks: Int = 1) -> NSEvent {
        NSEvent.mouseEvent(
            with: type, location: view.convert(p, to: nil), modifierFlags: [], timestamp: 0,
            windowNumber: wc.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: clicks, pressure: 1)!
    }

    /// Presses the graph at `(t, v)`, drags to each of `to` and lets go.
    private func pressGraph(_ t: Double, _ v: Double, to: [(Double, Double)] = []) {
        let g = fade.graph
        inspector.view.window?.contentView?.layoutSubtreeIfNeeded()
        g.mouseDown(with: mouse(.leftMouseDown, g, g.location(.init(t: t, v: v))))
        for p in to { g.mouseDragged(with: mouse(.leftMouseDragged, g, g.location(.init(t: p.0, v: p.1)))) }
        let end = to.last ?? (t, v)
        g.mouseUp(with: mouse(.leftMouseUp, g, g.location(.init(t: end.0, v: end.1))))
    }

    private func clickPath(_ x: Double, _ y: Double, clicks: Int = 1) {
        let c = fade.path.canvas
        inspector.view.window?.contentView?.layoutSubtreeIfNeeded()
        let p = c.viewPoint(CGPoint(x: x, y: y))
        c.mouseDown(with: mouse(.leftMouseDown, c, p, clicks: clicks))
        c.mouseUp(with: mouse(.leftMouseUp, c, p, clicks: clicks))
    }

    private var curvePoints: Int { kind?["fade_curve"]?["points"]?.arrayValue?.count ?? -1 }
    private var pathPoints: Int { kind?["path"]?["points"]?.arrayValue?.count ?? -1 }

    // MARK: The flows

    /// A Network cue that sends over a time moves by its Active Cues row, and sends from the new point.
    func testFlow6ANetworkCueThatSendsOverATimeMoves() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d", seconds: "20")
        click(net)
        await assertEventually { self.store.engineHeads[self.list] == self.net }
        try go()
        await assertEventually("it sends") {
            try? await self.engine.advance(seconds: 0.5)
            return self.wc.sidebar.scrubSpan(self.net) != nil
        }
        while one.receiveMessage() != nil {}
        try wc.activeRow(net).click(at: 0.75)
        await assertEventually("moved to 15 s") {
            try? await self.engine.advance(seconds: 0.05)
            return abs((self.store.progress[self.net]?.elapsed ?? 0) - 15) < 1
        }
        var last: Double?
        await assertEventually("the values go on from there") {
            try? await self.engine.advance(seconds: 0.2)
            while let m = self.one.receiveMessage() { last = self.floats([m]).first?.first ?? last }
            return (last ?? 0) > 0.74
        }
    }

    /// Flow: a 1D fade From 0 To 1 with `#v#` and the straight line sends floats that rise evenly, the
    /// last one To; "whole numbers" sends whole numbers only.
    func testA1DFadeSendsEvenlyRisingValuesUpToItsEndAndWholeNumbersWhenChosen() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d")
        XCTAssertEqual(fade.fromField.stringValue, "0")
        XCTAssertEqual(fade.toField.stringValue, "1")
        XCTAssertEqual(fade.curvePopup.titleOfSelectedItem, loc("inspector.network.curve.linear"))
        let sent = floats(try await fire())
        XCTAssertEqual(sent.count, 11)
        for (i, v) in sent.enumerated() { XCTAssertEqual(try XCTUnwrap(v.first), Double(i) / 10, accuracy: 1e-6) }
        choose(fade.numberPopup, loc("inspector.network.numberType.integers"))
        await assertEventually { self.kind?["number_type"]?.stringValue == "integers" }
        try typeValue("5", in: fade.toField)
        await assertEventually { self.kind?["fade_to"]?.doubleValue == 5 }
        let whole = try await fire()
        XCTAssertEqual(whole.first, "/x i:0")
        XCTAssertEqual(whole.last, "/x i:5")
        XCTAssertTrue(whole.allSatisfy { $0.hasPrefix("/x i:") }, "\(whole)")
    }

    /// Flow: the token in the address is replaced there too.
    func testA1DFadesValueGoesIntoTheAddress() async throws {
        try await makeFade("/ch/#v#/on 1", "inspector.network.fade1d")
        choose(fade.numberPopup, loc("inspector.network.numberType.integers"))
        try typeValue("10", in: fade.toField)
        await assertEventually { self.kind?["fade_to"]?.doubleValue == 10 }
        let sent = try await fire()
        XCTAssertEqual(sent, (0...10).map { "/ch/\($0)/on i:1" })
    }

    /// Flow (QLab 5 has no From and To here): a path drawn on the canvas, and GO:
    /// `#x#` and `#y#` move along it together, evenly by its length.
    func testA2DFadesTwoValuesMoveTogetherAlongTheDrawnPath() async throws {
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        await assertEventually("no path yet: broken") { self.isBroken(self.net) }
        XCTAssertFalse(fade.path.view.isHidden)
        XCTAssertTrue(fade.graph.isHidden)
        fade.path.toolButtons[PathTool.draw.rawValue].performClick(nil)
        clickPath(-40, 0)
        clickPath(0, 0)
        clickPath(0, 40)
        clickPath(0, 40, clicks: 2)
        await assertEventually("the path is the cue's") { self.pathPoints == 3 && !self.isBroken(self.net) }
        let drawn = fade.path.canvas.points
        guard drawn.count == 3 else { return XCTFail("\(drawn)") }
        let sent = floats(try await fire())
        XCTAssertEqual(sent.count, 11)
        for (i, v) in sent.enumerated() {
            let share = Double(i) / 5
            let (a, b) = i <= 5 ? (drawn[0], drawn[1]) : (drawn[1], drawn[2])
            let f = i <= 5 ? share : share - 1
            guard v.count == 2 else { return XCTFail("\(sent)") }
            XCTAssertEqual(v[0], a.x + (b.x - a.x) * f, accuracy: 0.5, "message \(i)")
            XCTAssertEqual(v[1], a.y + (b.y - a.y) * f, accuracy: 0.5, "message \(i)")
        }
    }

    /// Flow: a custom curve's shape is what is sent; its points removed, the values rise evenly again.
    func testACustomCurveIsFollowedAndWithItsPointsRemovedTheLineIsStraight() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d")
        pressGraph(0.3, 0.9)
        XCTAssertEqual(curvePoints, 0, "a straight line takes no points")
        choose(fade.curvePopup, loc("inspector.network.curve.custom"))
        await assertEventually { self.kind?["fade_curve"]?["type"]?.stringValue == "custom" }
        XCTAssertEqual(fade.curvePopup.item(withTitle: loc("inspector.network.curve.reset"))?.isEnabled, false)
        pressGraph(0.3, 0.6, to: [(0.3, 0.8), (0.3, 0.9)])
        await assertEventually { self.curvePoints == 1 }
        let shape = fade.graph.shape
        let curved = floats(try await fire()).compactMap(\.first)
        XCTAssertEqual(curved.count, 11)
        for (i, v) in curved.enumerated() {
            let want = FadeCurveSpec.drawn(shape, rising: true, at: Double(i) / 10)
            XCTAssertEqual(v, want, accuracy: 0.01, "message \(i)")
        }
        XCTAssertGreaterThan(curved[3], 0.5, "over the straight line")
        choose(fade.curvePopup, loc("inspector.network.curve.reset"))
        await assertEventually { self.curvePoints == 0 }
        XCTAssertEqual(fade.curvePopup.titleOfSelectedItem, loc("inspector.network.curve.custom"), "still custom")
        let straight = floats(try await fire()).compactMap(\.first)
        for (i, v) in straight.enumerated() { XCTAssertEqual(v, Double(i) / 10, accuracy: 1e-6) }
    }

    /// Flow: a fade whose message has no token, or a From or To that is not a number: the inspector says
    /// so, the first does not start and the show goes on.
    func testAFadeWithNoPlaceForItsValueDoesNotStartAndAValueThatIsNoNumberIsRefused() async throws {
        try await makeFade("/x 1", "inspector.network.fade1d")
        await assertEventually("shown broken") { self.isBroken(self.net) }
        XCTAssertEqual(inspector.networkTokenHint.stringValue, loc("inspector.network.tokenHint1d"))
        XCTAssertEqual(inspector.networkTokenHint.textColor, MarkColour.caution)
        try go()
        let silent = try await quiet()
        XCTAssertTrue(silent, "a broken cue sends nothing")
        await assertEventually("the show goes on") { self.store.engineHeads[self.list] == self.memo }
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        for (text, key) in [
            ("ten", "inspector.invalid.fadeValue"), ("", "inspector.invalid.fadeValue"),
            ("nan", "inspector.invalid.fadeValue"), ("2e9", "inspector.invalid.fadeValue"),
            ("0,5", "inspector.invalid.decimalComma"),
        ] {
            for field in [fade.fromField, fade.toField] {
                XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
                field.currentEditor()?.selectAll(nil)
                if text.isEmpty { try press("\u{7f}", code: 51) } else { try type(text) }
                try tab()
                XCTAssertEqual(inspector.messageLabel.stringValue, loc(key), "\"\(text)\"")
            }
            XCTAssertEqual([fade.fromField.stringValue, fade.toField.stringValue], ["0", "1"], "\"\(text)\"")
        }
        XCTAssertEqual(kind?["fade_from"]?.doubleValue, 0)
        XCTAssertEqual(kind?["fade_to"]?.doubleValue, 1)
        try await setMessageAndWait("/x #v#")
        await assertEventually { !self.isBroken(self.net) }
        XCTAssertEqual(inspector.networkTokenHint.textColor, .secondaryLabelColor)
    }

    // MARK: Editing

    /// A point's drag is one undo step, Delete removes the chosen point, the readout gives the value
    /// sent at its time, and a new To takes the points away.
    func testTheGraphsPointsUndoDeleteReadOutAndGoWithANewEnd() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d", seconds: "10")
        try typeValue("200", in: fade.toField)
        choose(fade.curvePopup, loc("inspector.network.curve.custom"))
        await assertEventually { self.kind?["fade_curve"]?["type"]?.stringValue == "custom" }
        XCTAssertNil(fade.graph.readoutText, "no point chosen")
        pressGraph(0.5, 0.5, to: [(0.5, 0.6), (0.5, 0.7), (0.5, 0.75)])
        await assertEventually { self.curvePoints == 1 }
        let value = 200 * FadeCurveSpec.drawn(fade.graph.shape, rising: true, at: 0.5)
        XCTAssertEqual(
            fade.graph.readoutText,
            String(format: loc("inspector.network.readout"), String(format: "%.3f", value), CueTime.running(5)))
        pressGraph(0.8, 0.2)
        await assertEventually { self.curvePoints == 2 }
        XCTAssertTrue(wc.window?.firstResponder === fade.graph)
        try press("\u{7f}", code: 51)
        await assertEventually("Delete takes the chosen point") { self.curvePoints == 1 }
        await wc.editor.undo()
        await assertEventually { self.curvePoints == 2 }
        await wc.editor.undo()
        await assertEventually { self.curvePoints == 1 }
        await wc.editor.undo()
        await assertEventually("the drag was one step") { self.curvePoints == 0 }
        await wc.editor.redo()
        await assertEventually { self.curvePoints == 1 }
        try typeValue("100", in: fade.toField)
        await assertEventually("a new end leaves no points") {
            self.curvePoints == 0 && self.fade.graph.shape.points.isEmpty
        }
    }

    /// The chosen point does not follow the selection: Delete on the next cue's curve removes nothing.
    func testAPointChosenOnOneCuesCurveIsNotChosenOnTheNext() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d")
        choose(fade.curvePopup, loc("inspector.network.curve.custom"))
        pressGraph(0.5, 0.8)
        await assertEventually { self.curvePoints == 1 }
        let same = (kind?.objectValue ?? [:]).filter { ["fade_type", "fade_curve", "duration"].contains($0.key) }
        let second = await wc.editor.add(.network)
        let other = try XCTUnwrap(second)
        guard case .success = await store.send(command: .setProperty(other, .kindFields(same)))
        else { return XCTFail("copy") }
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        pressGraph(0.5, 0.8)
        XCTAssertNotNil(fade.graph.chosen)
        click(other)
        await assertEventually { self.inspector.cue?.id == other && self.fade.graph.shape.points.count == 1 }
        XCTAssertNil(fade.graph.chosen)
    }

    /// With live fade preview on, a point moved on the path is sent as it moves; off, nothing is.
    func testThePreviewSwitchSendsAMovedPathPointAtOnce() async throws {
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        fade.path.toolButtons[PathTool.draw.rawValue].performClick(nil)
        clickPath(-20, 0)
        clickPath(20, 0)
        clickPath(20, 0, clicks: 2)
        await assertEventually { self.pathPoints == 2 }
        if store.liveFadePreview { fade.previewButton.performClick(nil) }
        await assertEventually { !self.store.liveFadePreview }
        clickPath(20, 0)
        fade.path.canvas.keyDown(with: try key("\u{F700}", code: 126))
        let off = try await quiet()
        XCTAssertTrue(off, "the switch is off")
        fade.previewButton.performClick(nil)
        await assertEventually {
            self.store.liveFadePreview && self.fade.previewButton.accessibilityValue() as? String == "1"
        }
        fade.path.canvas.keyDown(with: try key("\u{F700}", code: 126))
        let got = await received(one)
        let y = try XCTUnwrap(got.flatMap { floats([$0]).first?.last })
        XCTAssertEqual(y, fade.path.canvas.points[1].y, accuracy: 0.01)
        fade.previewButton.performClick(nil)
    }

    /// Return in a path box gives the keys back: Space after it is GO, and the box keeps its number.
    func testReturnInAPathBoxGivesTheKeysBackSoSpaceFiresGo() async throws {
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        let path = fade.path
        path.toolButtons[PathTool.draw.rawValue].performClick(nil)
        clickPath(-40, 0)
        clickPath(40, 0)
        clickPath(40, 0, clicks: 2)
        await assertEventually { self.pathPoints == 2 }
        path.toolButtons[PathTool.select.rawValue].performClick(nil)
        path.canvas.select([1])
        let typed: [(NSTextField, String, String)] = [
            (path.widthField, "300", "300"), (path.heightField, "200", "200"),
            (path.pointXField, "25", "25.0"), (path.pointYField, "12", "12.0"),
        ]
        for (field, text, reads) in typed {
            XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
            field.currentEditor()?.selectAll(nil)
            try type(text)
            try press("\r", code: 36)
            XCTAssertFalse(wc.window?.firstResponder is NSText, "Return gave the keys back from \(text)")
            try press(" ", code: 49)
            let sent = await received(one)
            XCTAssertNotNil(sent, "Space after \(text) is GO")
            XCTAssertEqual(field.stringValue, reads)
            // The fade runs on for its second; the next round starts clean.
            _ = await eventually {
                try? await self.engine.advance(seconds: 0.2)
                return self.store.cueStates[self.net]?.state != .running
            }
            while one.receiveMessage() != nil {}
            click(net)
            await assertEventually { self.inspector.cue?.id == self.net }
        }
        // Esc drops what was typed and gives the keys back too.
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(path.widthField))
        path.widthField.currentEditor()?.selectAll(nil)
        try type("9")
        try press("\u{1B}", code: 53)
        XCTAssertFalse(wc.window?.firstResponder is NSText)
        XCTAssertEqual(path.widthField.stringValue, "300")
        XCTAssertEqual(held(net, "path", "width")?.doubleValue, 300)
    }

    /// A pinch on the canvas zooms it (QLab 5 manual p. 369).
    func testAPinchOnThePathCanvasZooms() async throws {
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        let canvas = fade.path.canvas
        inspector.view.window?.layoutIfNeeded()
        let before = canvas.scale
        let pinch = GestureEvent()
        pinch.mag = 0.5
        canvas.magnify(with: pinch)
        XCTAssertEqual(canvas.scale, before * 1.5, accuracy: 1e-9)
        pinch.mag = -0.5
        canvas.magnify(with: pinch)
        XCTAssertEqual(canvas.scale, before * 0.75, accuracy: 1e-9)
    }

    /// A canvas opens showing its cue's whole path, however the last one was left; the view stays while
    /// that cue is edited and undone.
    func testTheCanvasOpensOnEachCuesWholePathAndKeepsItsViewWhileThatCueIsEdited() async throws {
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        let same = (kind?.objectValue ?? [:]).filter { ["fade_type", "duration"].contains($0.key) }
        func path(_ ps: [(Double, Double)]) -> JSONValue {
            .object(["points": points(ps, "x", "y")])
        }
        let near = try await addCue(.network, same.merging(["path": path([(-40, 0), (40, 0)])]) { $1 })
        let far = try await addCue(.network, same.merging(["path": path([(3000, 2000), (8000, 6000)])]) { $1 })
        let canvas = fade.path.canvas
        func shown() -> Bool {
            canvas.points.allSatisfy { canvas.drawingRoom.contains(canvas.viewPoint($0)) }
        }
        await select(near, tab: "network")
        await assertEventually { canvas.points.count == 2 }
        XCTAssertEqual(canvas.zoom, 1)
        canvas.zoomBy(4)
        canvas.pan = CGPoint(x: 500, y: 700)
        await select(far, tab: "network")
        await assertEventually { canvas.points.first?.x == 3000 }
        inspector.view.window?.layoutIfNeeded()
        XCTAssertTrue(shown(), "the whole path, not the view the last cue was left in")
        await select(near, tab: "network")
        await assertEventually { canvas.points.first?.x == -40 }
        XCTAssertEqual(canvas.zoom, 1)
        XCTAssertEqual(canvas.pan, .zero)
        canvas.zoomBy(2)
        canvas.pan = CGPoint(x: 30, y: -10)
        canvas.select([0])
        canvas.moveSelected(x: -900)
        await assertEventually { self.held(near, "path", "points")?.arrayValue?.first?["x"]?.doubleValue == -900 }
        await wc.editor.undo()
        await assertEventually { canvas.points.first?.x == -40 }
        XCTAssertEqual(canvas.zoom, 2)
        XCTAssertEqual(canvas.pan, CGPoint(x: 30, y: -10))
    }

    /// The pointer's and a chosen point's coordinates are drawn clear of the X and Y boxes.
    func testTheCoordinateReadoutsStandClearOfThePointBoxes() async throws {
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        let canvas = fade.path.canvas
        fade.path.toolButtons[PathTool.draw.rawValue].performClick(nil)
        clickPath(-20, 0)
        clickPath(20, 0)
        clickPath(20, 0, clicks: 2)
        await assertEventually { self.pathPoints == 2 }
        canvas.select([1])
        inspector.view.window?.layoutIfNeeded()
        for field in [fade.path.pointXField, fade.path.pointYField] {
            let box = canvas.convert(field.bounds, from: field)
            for at in [CGPoint(x: box.midX, y: box.midY), CGPoint(x: box.minX - 6, y: box.minY + 10)] {
                let (_, frame) = canvas.readout(canvas.value(at: at), at: at, dx: 14, dy: -18)
                XCTAssertFalse(frame.intersects(box), "\(frame) over \(box)")
                XCTAssertTrue(canvas.bounds.contains(frame))
            }
        }
    }

    /// With no duration, or durations that differ, the 1D graph shows no times.
    func testTheGraphShowsNoTimesWithoutOneDuration() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d")
        XCTAssertEqual(fade.graph.timeLabels.first, "0.0")
        XCTAssertNotEqual(Set(fade.graph.timeLabels).count, 1)
        try typeDuration("0")
        await assertEventually { self.fade.graph.timeLabels.isEmpty }
        let same = (kind?.objectValue ?? [:]).filter { ["fade_type"].contains($0.key) }
        try typeDuration("2")
        await assertEventually { !self.fade.graph.timeLabels.isEmpty }
        let other = try await addCue(.network, same.merging(["duration": .double(5)]) { $1 })
        wc.cueList.selectAsUser([net, other])
        await assertEventually { self.fade.graph.timeLabels.isEmpty }
    }

    func testShowModeLocksTheFadesControls() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d")
        choose(fade.curvePopup, loc("inspector.network.curve.custom"))
        await assertEventually { self.fade.graph.isEditable }
        let controls: [NSControl] = [fade.numberPopup, fade.curvePopup, fade.fromField, fade.toField]
        await wc.requestShowMode(true)
        XCTAssertTrue(controls.allSatisfy { !$0.isEnabled })
        XCTAssertFalse(fade.graph.isEditable)
        pressGraph(0.5, 0.8)
        XCTAssertEqual(curvePoints, 0)
        await wc.requestShowMode(false)
        XCTAssertTrue(controls.allSatisfy(\.isEnabled))
        await assertEventually { self.fade.graph.isEditable }
    }

    /// Show Mode refuses every edit of a 2D fade's path: drawing, dragging, the keys, the tools, the boxes
    /// and the size. Neither the show's path nor a message to its destination follows from any.
    func testShowModeRefusesEveryEditOfThePath() async throws {
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        let path = fade.path
        path.toolButtons[PathTool.draw.rawValue].performClick(nil)
        clickPath(-20, 0)
        clickPath(20, 0)
        clickPath(20, 0, clicks: 2)
        await assertEventually { self.pathPoints == 2 }
        path.toolButtons[PathTool.select.rawValue].performClick(nil)
        clickPath(20, 0)
        if !store.liveFadePreview { fade.previewButton.performClick(nil) }
        await assertEventually { self.store.liveFadePreview }
        let before = try XCTUnwrap(kind?["path"])
        await wc.requestShowMode(true)
        let canvas = path.canvas
        let shown = canvas.points
        let (from, to) = (canvas.viewPoint(CGPoint(x: 20, y: 0)), canvas.viewPoint(CGPoint(x: 5, y: 30)))
        canvas.mouseDown(with: mouse(.leftMouseDown, canvas, from))
        canvas.mouseDragged(with: mouse(.leftMouseDragged, canvas, to))
        canvas.mouseUp(with: mouse(.leftMouseUp, canvas, to))
        canvas.keyDown(with: try key("\u{F700}", code: 126))
        canvas.keyDown(with: try key("\u{7f}", code: 51))
        let tools = path.toolButtons + [path.flipVerticalButton, path.turnButton, path.reverseButton]
        let controls: [NSControl] =
            tools + [
                path.smoothCheck, path.loopCheck, path.originPopup, path.resetPointsButton, path.widthField,
                path.heightField, path.pointXField, path.pointYField,
            ]
        for c in controls {
            XCTAssertFalse(c.isEnabled, c.accessibilityIdentifier())
            // Not a pop-up: one not locked would open its menu and wait for a click.
            if !(c is NSPopUpButton) { (c as? NSButton)?.performClick(nil) }
        }
        clickPath(-40, 10, clicks: 2)
        let silent = try await quiet()
        XCTAssertTrue(silent, "nothing sent")
        XCTAssertEqual(kind?["path"], before)
        XCTAssertEqual(canvas.points, shown)
        await wc.requestShowMode(false)
        clickPath(20, 0)
        canvas.keyDown(with: try key("\u{F700}", code: 126))
        await assertEventually("editing again") { self.kind?["path"] != before }
        fade.previewButton.performClick(nil)
    }

    /// Adds a cue of `type` after the selected one and gives its kind `fields`.
    private func addCue(_ type: NewCueKind, _ fields: [String: JSONValue]) async throws -> ModelID {
        let added = await wc.editor.add(type)
        let id = try XCTUnwrap(added)
        guard case .success = await store.send(command: .setProperty(id, .kindFields(fields))) else {
            XCTFail("the engine refused \(fields)")
            throw CancellationError()
        }
        return id
    }

    private func points(_ ps: [(Double, Double)], _ a: String, _ b: String) -> JSONValue {
        .array(ps.map { .object([a: .double($0.0), b: .double($0.1)]) })
    }

    private func held(_ id: ModelID, _ path: String...) -> JSONValue? {
        path.reduce(store.model?.cue(id)?.raw["kind"]) { $0?[$1] }
    }

    private func setMode(show on: Bool) async {
        wc.setShowMode(on)
        await assertEventually { self.store.showMode == on && self.inspector.isLocked == on }
    }

    private func select(_ id: ModelID, tab: String) async {
        click(id)
        await assertEventually { self.inspector.cue?.id == id }
        inspector.tabView.selectTabViewItem(withIdentifier: tab)
        inspector.view.window?.layoutIfNeeded()
    }

    /// Show Mode coming on in the middle of a drag (from a console, say) ends the drag: back in Edit Mode the
    /// next cue shows its own curve, and a click there adds to its own points.
    func testShowModeInTheMiddleOfADragLeavesTheNextCueItsOwnCurve() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d")
        choose(fade.curvePopup, loc("inspector.network.curve.custom"))
        await assertEventually { self.fade.graph.isEditable }
        let curve: JSONValue = .object([
            "type": .string("custom"), "parameter": .double(1), "points": points([(0.25, 0.9)], "t", "v"),
        ])
        let other = try await addCue(
            .network, ["fade_type": .string("fade_1d"), "duration": .double(1), "fade_curve": curve])
        await select(net, tab: "network")
        let g = fade.graph
        g.mouseDown(with: mouse(.leftMouseDown, g, g.location(.init(t: 0.5, v: 0.5))))
        g.mouseDragged(with: mouse(.leftMouseDragged, g, g.location(.init(t: 0.6, v: 0.2))))
        await setMode(show: true)
        g.mouseUp(with: mouse(.leftMouseUp, g, g.location(.init(t: 0.6, v: 0.2))))
        await setMode(show: false)
        await select(other, tab: "network")
        await assertEventually { g.isEditable }
        XCTAssertEqual(g.shape.points.map(\.t), [0.25], "its own curve")
        pressGraph(0.8, 0.4)
        await assertEventually { self.held(other, "fade_curve", "points")?.arrayValue?.count == 2 }
        let first = held(other, "fade_curve", "points")?.arrayValue?.first
        XCTAssertEqual(try XCTUnwrap(first?["t"]?.doubleValue), 0.25, accuracy: 1e-6)
        XCTAssertEqual(try XCTUnwrap(first?["v"]?.doubleValue), 0.9, accuracy: 1e-6)
    }

    /// A Fade cue's own curve: a drag stays with the Fade it began on when another is selected under it, and
    /// ends with Show Mode though its release never comes.
    func testADragOnAFadesCurveStaysWithItsFadeAndEndsWithShowMode() async throws {
        func curve(_ t: Double) -> [String: JSONValue] {
            let one = { (v: Double) -> JSONValue in
                .object([
                    "type": .string("custom"), "parameter": .double(1), "points": self.points([(t, v)], "t", "v"),
                ])
            }
            return ["curve": .object(["audio_domain": .string("slider"), "rising": one(0.5), "falling": one(0.5)])]
        }
        let a = try await addCue(.fade, curve(0.3))
        let b = try await addCue(.fade, curve(0.7))
        func times(_ id: ModelID) -> [Double] {
            (held(id, "curve", "rising", "points")?.arrayValue ?? []).compactMap { $0["t"]?.doubleValue }
        }
        await select(a, tab: "curve")
        let r = inspector.fadeSettings.risingView
        await assertEventually { r.isEditable && r.shape.points.map(\.t) == [0.3] }
        r.press(at: r.location(.init(t: 0.3, v: 0.5)))
        r.drag(to: r.location(.init(t: 0.4, v: 0.5)))
        click(b)
        await assertEventually { self.inspector.cue?.id == b }
        r.drag(to: r.location(.init(t: 0.5, v: 0.5)))
        await assertEventually { times(a).first.map { abs($0 - 0.5) < 0.02 } == true }
        XCTAssertEqual(times(b), [0.7], "the other Fade keeps its curve")
        await setMode(show: true)
        await setMode(show: false)
        await select(b, tab: "curve")
        await assertEventually("its own curve") { r.shape.points.map(\.t) == [0.7] }
        XCTAssertNil(inspector.fadeSettings.gesture)
    }

    /// A drag on a Fade's path and then one on a Network cue's are two undo steps; and leaving the tab ends a
    /// drag on a Fade's path, so what the pointer does after moves nothing.
    func testADragOnAFadesPathAndOneOnANetworkCuesAreTwoUndoSteps() async throws {
        let path: JSONValue = .object(["on": .bool(true), "points": points([(-20, 0), (20, 0)], "x", "y")])
        let mover = try await addCue(.fade, ["path": path])
        let sender = try await addCue(
            .network,
            ["fade_type": .string("fade_2d"), "duration": .double(1), "path": .object(["points": path["points"]!])])
        func end(_ id: ModelID) -> Double? { held(id, "path", "points")?.arrayValue?.last?["y"]?.doubleValue }
        /// Drags the last point 10 up, and lets go if `release`.
        func drag(_ c: FadePathCanvas, release: Bool = true) {
            guard let p = c.points.last else { return XCTFail("no points") }
            let to = c.viewPoint(CGPoint(x: p.x, y: p.y + 10))
            c.mouseDown(with: mouse(.leftMouseDown, c, c.viewPoint(p)))
            c.mouseDragged(with: mouse(.leftMouseDragged, c, to))
            if release { c.mouseUp(with: mouse(.leftMouseUp, c, to)) }
        }
        await select(mover, tab: "fadeGeometry")
        let canvas = inspector.fadeGeometry.path.canvas
        await assertEventually { canvas.points.count == 2 }
        drag(canvas)
        await assertEventually { (end(mover) ?? 0) > 5 }
        await select(sender, tab: "network")
        await assertEventually { self.fade.path.canvas.points.count == 2 }
        drag(fade.path.canvas)
        await assertEventually { (end(sender) ?? 0) > 5 }
        await wc.editor.undo()
        await assertEventually("the last drag undone") { end(sender) == 0 }
        XCTAssertGreaterThan(try XCTUnwrap(end(mover)), 5, "the first one stands")

        await select(mover, tab: "fadeGeometry")
        drag(canvas, release: false)
        XCTAssertTrue(canvas.isDragging)
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        XCTAssertFalse(canvas.isDragging)
        await assertEventually { (end(mover) ?? 0) > 15 }
        let left = try XCTUnwrap(end(mover))
        canvas.mouseDragged(with: mouse(.leftMouseDragged, canvas, canvas.viewPoint(.zero)))
        await settle()
        XCTAssertEqual(end(mover), left)
    }

    /// A path's box typed in and not left is committed by Show Mode and by Save and Close, on a Network cue
    /// and on a Fade; one that cannot be is refused, and they stop.
    func testATypedPathBoxIsCommittedBeforeShowModeAndClose() async throws {
        func typeIn(_ field: NSTextField, _ text: String) throws {
            XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
            field.currentEditor()?.selectAll(nil)
            try type(text)
        }
        try await makeFade("/x #x# #y#", "inspector.network.fade2d")
        try typeIn(fade.path.widthField, "250")
        await wc.requestShowMode(true)
        await assertEventually { self.store.showMode }
        XCTAssertEqual(held(net, "path", "width")?.doubleValue, 250)
        await wc.requestShowMode(false)
        await assertEventually { !self.inspector.isLocked }

        let path: JSONValue = .object(["on": .bool(true), "points": points([(-20, 0), (20, 0)], "x", "y")])
        let mover = try await addCue(.fade, ["path": path])
        await select(mover, tab: "fadeGeometry")
        let panel = inspector.fadeGeometry.path
        await assertEventually { panel.canvas.points.count == 2 }
        try typeIn(panel.heightField, "300")
        let height = await wc.commitPendingEdits()
        XCTAssertTrue(height)
        XCTAssertEqual(held(mover, "path", "height")?.doubleValue, 300)
        panel.canvas.select([1])
        try typeIn(panel.pointXField, "33")
        let point = await wc.commitPendingEdits()
        XCTAssertTrue(point)
        XCTAssertEqual(held(mover, "path", "points")?.arrayValue?.last?["x"]?.doubleValue, 33)
        try typeIn(panel.widthField, "wide")
        let bad = await wc.commitPendingEdits()
        XCTAssertFalse(bad, "a refused value stops the close")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.fadePath.badSize"))
    }

    /// Several cues: an edit goes to each in one undo step; where their curves differ the tab says so,
    /// and a shape chosen makes them alike.
    func testSeveralNetworkCuesTakeAFadeEditTogether() async throws {
        try await makeFade("/x #v#", "inspector.network.fade1d")
        choose(fade.curvePopup, loc("inspector.network.curve.custom"))
        pressGraph(0.5, 0.8)
        await assertEventually { self.curvePoints == 1 }
        let added = await wc.editor.add(.network)
        let other = try XCTUnwrap(added)
        func held(_ id: ModelID, _ field: String) -> JSONValue? { store.model?.cue(id)?.raw["kind"]?[field] }
        guard
            case .success = await store.send(
                command: .setProperty(other, .kindFields(["fade_type": .string("fade_1d"), "fade_to": .double(7)])))
        else { return XCTFail("other") }
        wc.cueList.selectAsUser([net, other])
        await assertEventually { self.inspector.isBatch && !self.fade.differLabel.isHidden }
        XCTAssertTrue(fade.graph.isHidden)
        XCTAssertEqual(fade.differLabel.stringValue, loc("inspector.network.differ.curve"))
        XCTAssertEqual(fade.toField.placeholderString, loc("inspector.mixed"))
        choose(fade.curvePopup, loc("inspector.network.curve.linear"))
        await assertEventually("alike again") { !self.fade.graph.isHidden && self.fade.differLabel.isHidden }
        await assertEventually { self.curvePoints == 0 }
        try typeValue("3", in: fade.toField)
        await assertEventually {
            held(self.net, "fade_to")?.doubleValue == 3 && held(other, "fade_to")?.doubleValue == 3
        }
        await wc.editor.undo()
        await assertEventually("one undo step") {
            held(self.net, "fade_to")?.doubleValue == 1 && held(other, "fade_to")?.doubleValue == 7
        }
        guard
            case .success = await store.send(command: .setProperty(other, .kindFields(["fade_type": .string("none")])))
        else { return XCTFail("none") }
        await assertEventually("fades that differ leave the message alone") {
            self.fade.layout == .message && self.fade.numberPopup.indexOfSelectedItem == 0
        }
    }

    /// A window at its least size keeps it when its cue is given a fade, which needs more beside the message.
    func testChoosingAFadeNeverWidensTheWindow() async throws {
        let window = try XCTUnwrap(wc.window)
        try await setMessageAndWait("/x #v# #x# #y#")
        window.setFrame(NSRect(origin: .zero, size: NSSize(width: 800, height: 500)), display: false)
        window.layoutIfNeeded()
        XCTAssertEqual(window.frame.width, 800, "the window's least width")
        for (title, layout) in [
            ("inspector.network.fade1d", NetworkFadeLayout.curve), ("inspector.network.fade2d", .path),
            ("inspector.network.noFade", .message),
        ] {
            choose(inspector.networkFadePopup, loc(title))
            await assertEventually { self.fade.layout == layout }
            window.layoutIfNeeded()
            XCTAssertEqual(window.frame.width, 800, "\(layout)")
        }
    }

    /// Nothing on the tab lies over anything else or outside it, at every window size and fade.
    func testTheFadeTabsPiecesNeverOverlap() async throws {
        let window = try XCTUnwrap(wc.window)
        try await setMessageAndWait("/x #v# #x# #y#")
        for (title, layout) in [
            ("inspector.network.noFade", NetworkFadeLayout.message), ("inspector.network.fade1d", .curve),
            ("inspector.network.fade2d", .path),
        ] {
            choose(inspector.networkFadePopup, loc(title))
            await assertEventually { self.fade.layout == layout }
            for size in [
                NSSize(width: 1760, height: 930), NSSize(width: 1000, height: 700), NSSize(width: 800, height: 500),
            ] {
                window.setFrame(NSRect(origin: .zero, size: size), display: false)
                window.contentView?.layoutSubtreeIfNeeded()
                func frame(_ v: NSView) -> NSRect { v.convert(v.bounds, to: fade.view) }
                var pieces = [
                    ("message", frame(inspector.networkMessageField)), ("hint", frame(inspector.networkTokenHint)),
                    ("patch", frame(inspector.networkPatchPopup)), ("send", frame(inspector.networkSendButton)),
                ]
                switch layout {
                case .message: break
                case .curve:
                    pieces += [
                        ("graph", frame(fade.graph)), ("from", frame(fade.fromField)), ("to", frame(fade.toField)),
                        ("shape", frame(fade.curvePopup)),
                    ]
                case .path:
                    pieces += [
                        ("canvas", frame(fade.path.canvas)), ("preview", frame(fade.previewButton)),
                    ]
                }
                let all = fade.view.bounds.insetBy(dx: -0.5, dy: -0.5)
                for (i, a) in pieces.enumerated() {
                    XCTAssertGreaterThan(a.1.width, 20, "\(a.0) \(layout) \(size)")
                    XCTAssertTrue(all.contains(a.1), "\(a.0) \(a.1) outside \(all) \(layout) \(size)")
                    for b in pieces[(i + 1)...] {
                        let over = a.1.intersection(b.1)
                        XCTAssertFalse(over.width > 1 && over.height > 1, "\(a.0) over \(b.0) \(layout) \(size)")
                    }
                }
            }
        }
    }
}
