// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The timing and loops tab of an Audio cue (AUD-11, AUD-12, AUD-14): the waveform drawing model,
/// the trim handles and fields, the play count, and how peaks are fetched, on the real engine
/// (which reads the file for `waveform` and applies the `kind` edits). The wire is recorded to check
/// what the tab sends and when.
@MainActor
final class TimeLoopsTests: XCTestCase {
    /// Intro: an Audio cue of a 62.5 s stereo file, untrimmed, played once (the demo show with a
    /// longer a.wav written for these tests).
    static let intro = TestSnapshots.intro

    private var rig: Rig!
    private var vc: InspectorViewController!
    private var window: NSWindow!
    private var panel: TimeLoopsPanel { vc.timeLoops }
    private var wave: WaveformView { vc.timeLoops.waveform }

    /// The tests of pure drawing and editing logic: they need no engine (and run in engine-free runs).
    private static let engineFree = [
        "testDrawingStacksChannelsAndSpansMinToMax", "testDrawingFollowsTheZoom",
        "testALiveResizeAsksForPeaksOnceWhenItEnds",
        "testTheRulersFirstLabelIsNotUnderTheStartHandle", "testSliceChangesApplyToTheCurrentKind",
        "testTheDrawnFadeShapeIsCoresCurve", "testViewportZoomKeepsTheAnchorAndStaysInTheFile",
        "testViewportPanStopsAtTheFileEnds",
        "testAReadStillOutForAnotherCueDoesNotLandOnTheCueShown",
        "testOneReadIsOutAtATimeAndTheLatestAskIsMade", "testARefusedReadIsAskedAgain",
        "testTheBuiltInFadeShapeReadsAndWritesTheEnginesForm", "testFadePointsKeepTheirOrderAndLimit",
        "testLoopPassTimesFollowTheRate", "testTheRateIsReadFromTheProgress",
        "testARateIsTypedAndShownAsTheEngineHoldsIt",
    ]

    override func setUp() async throws {
        if Self.engineFree.contains(where: { name.contains($0) }) { return }
        rig = try await Rig.open("Demo") { show in
            try writeWAV(show.appendingPathComponent("media/a.wav"), seconds: 62.5)
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue,
                    var kind = cues.first?["kind"]
                else { return XCTFail("the demo show has no first cue") }
                kind.set("last_slice_play_count", .int(1))
                cues[0].set("kind", kind)
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
            }
        }
        vc = InspectorViewController(store: rig.store)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = vc.view
    }

    override func tearDown() async throws {
        window?.close()
        rig?.client.stop()
        (window, vc, rig) = (nil, nil, nil)
    }

    /// Selects Intro and shows its tab, the waveform at least 625 points wide (10 points a second or more).
    private func showIntro() async {
        vc.setSelection([Self.intro])
        vc.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        vc.view.layoutSubtreeIfNeeded()
        if wave.bounds.width < 625 { wave.setFrameSize(NSSize(width: 625, height: 120)) }
        await panel.loading?.value
        await assertEventually("the peaks came") { self.wave.peaks != nil }
    }

    private var kinds: [JSONValue] {
        rig.wire.sent.compactMap {
            guard case .command(_, let c, _) = $0, let cmd = JSONValue.parse((try? c.json.text()) ?? ""),
                cmd["property"]?["type"]?.stringValue == "kind_fields"
            else { return nil }
            return normalised(cmd["property"]?["value"])
        }
    }

    private var waveformRequests: Int {
        rig.wire.requestCount { if case .waveform = $0 { return true } else { return false } }
    }

    private func type(_ field: NSTextField, _ text: String) {
        field.stringValue = text
        panel.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field))
    }

    private func fire(_ control: NSControl) { _ = control.target?.perform(control.action, with: control) }

    // MARK: Drawing model

    /// AUD-14: all channels are drawn as one waveform; a column spans the highest to the lowest
    /// sample of any channel in the bucket about the middle, and silence is a one-point hairline.
    func testDrawingCombinesChannelsAndSpansMinToMax() {
        let peaks = WaveformPeaks(
            cue: Self.intro, duration: 4, start: 0, end: 4,
            channels: [
                .init(min: [-32767, 0, -16384, 0], max: [32767, 0, 16384, 0]),
                .init(min: [0, 0, 0, -32767], max: [0, 0, 0, 0]),
            ])
        let d = WaveformDrawing(
            peaks: peaks, scale: WaveformScale(start: 0, end: 4, width: 4),
            in: CGRect(x: 0, y: 0, width: 4, height: 100))
        XCTAssertEqual(d.rect, CGRect(x: 0, y: 0, width: 4, height: 100), "one waveform over the whole area")
        XCTAssertEqual(d.columns.map(\.x), [0.5, 1.5, 2.5, 3.5])
        // Full scale fills 95 % of the half-height each way; half scale half that.
        XCTAssertEqual(d.columns[0].top, 50 - 47.5, accuracy: 0.01)
        XCTAssertEqual(d.columns[0].bottom, 50 + 47.5, accuracy: 0.01)
        XCTAssertEqual(d.columns[2].top, 50 - 47.5 * 16384 / 32767, accuracy: 0.01)
        XCTAssertEqual(d.columns[1].bottom - d.columns[1].top, 1, "silence is a hairline")
        XCTAssertEqual(d.columns[3].bottom, 50 + 47.5, accuracy: 0.01, "the second channel's peak shows too")
    }

    /// Zoomed in, each column takes only the buckets under it; columns past the peaks are left out.
    func testDrawingFollowsTheZoom() {
        let peaks = WaveformPeaks(
            cue: Self.intro, duration: 2, start: 0, end: 2,
            channels: [.init(min: [32767, -32767], max: [32767, -32767])])
        let zoomed = WaveformDrawing(
            peaks: peaks, scale: WaveformScale(start: 0, end: 1, width: 2),
            in: CGRect(x: 0, y: 0, width: 2, height: 100))
        XCTAssertEqual(zoomed.columns.map(\.top), [50 - 47.5, 50 - 47.5], "the first bucket only")
        let wide = WaveformDrawing(
            peaks: peaks, scale: WaveformScale(start: 0, end: 4, width: 4),
            in: CGRect(x: 0, y: 0, width: 4, height: 100))
        XCTAssertEqual(wide.columns.count, 2, "nothing is drawn past the file's end")
    }

    /// The ruler's first label starts beside the start handle's triangle, wherever the handle is, and a
    /// label that would run under the end handle is left out.
    func testTheRulersFirstLabelIsNotUnderTheStartHandle() {
        let wave = WaveformView(frame: NSRect(x: 0, y: 0, width: 600, height: 120))
        wave.duration = 60
        wave.scale = WaveformScale(start: 0, end: 60, width: 600)
        let width: (String) -> CGFloat = { _ in 42 }
        let first = wave.rulerMarks(labelWidth: width).first
        XCTAssertEqual(first?.text, "00:00.00")
        XCTAssertGreaterThanOrEqual(first?.labelX ?? 0, wave.scale.x(0) + WaveformView.handleWidth, "beside the handle")
        wave.trimStart = 10
        let moved = wave.rulerMarks(labelWidth: width).first { $0.text == "00:10.00" }
        XCTAssertGreaterThanOrEqual(moved?.labelX ?? 0, wave.scale.x(10) + WaveformView.handleWidth)
        let before = wave.rulerMarks(labelWidth: width).first { $0.text == "00:00.00" }
        XCTAssertEqual(before?.labelX ?? 0, 2, "a label clear of the handle stays where it was")
        wave.trimEnd = 22
        let marks = wave.rulerMarks(labelWidth: width)
        XCTAssertNil(marks.first { $0.text == "00:20.00" }?.labelX, "no label under the end handle's triangle")
        XCTAssertNotNil(marks.first { $0.text == "00:20.00" }, "its tick stays")
    }

    /// The reset button reads as off in dark appearance too: a disabled symbol button is tinted grey, an
    /// enabled one draws as the other buttons do.
    func testTheResetButtonIsGreyWhileOffAndNormalWhileOn() async throws {
        await showIntro()
        panel.showPreview(active: false, canPreview: true)
        XCTAssertFalse(panel.resetButton.isEnabled)
        XCTAssertEqual(panel.resetButton.contentTintColor, .disabledControlTextColor)
        XCTAssertNil(panel.previewButton.contentTintColor)
        panel.showPreview(active: true, canPreview: true)
        XCTAssertTrue(panel.resetButton.isEnabled)
        XCTAssertNil(panel.resetButton.contentTintColor)
    }

    /// Time & Loops: the slice buttons sit in the left column with the trims, under the play controls; the reset and
    /// preview buttons sit under the waveform beside zoom; preview plays the cue and reset ends it.
    func testSliceButtonsSitInTheLeftColumnWithResetAndPreviewButtons() async throws {
        vc.onTransport = { action in Task { _ = await self.rig.store.transport(action) } }
        await showIntro()
        let host: NSView = vc.view
        func frame(_ v: NSView) -> NSRect { host.convert(v.bounds, from: v) }
        let wave = frame(self.wave)
        for b in [panel.deleteSlicesButton, panel.addSliceButton] {
            XCTAssertLessThanOrEqual(frame(b).maxX, wave.minX + 0.5, "\(b.title) is left of the waveform")
            XCTAssertLessThanOrEqual(frame(b).minX, frame(panel.startField).maxX, "in the trims' column")
            XCTAssertLessThanOrEqual(frame(b).maxY, frame(panel.loopRadio).minY + 0.5, "under the play controls")
        }
        let zoom = frame(panel.zoomInButton)
        for b in [panel.resetButton, panel.previewButton] {
            XCTAssertLessThanOrEqual(
                frame(b).maxY, wave.minY + 0.5, "\(b.accessibilityLabel() ?? "") is under the waveform")
            XCTAssertEqual(frame(b).midY, zoom.midY, accuracy: 3, "level with zoom")
            XCTAssertGreaterThanOrEqual(frame(b).minX, zoom.minX, "right of the zoom buttons")
        }
        XCTAssertFalse(panel.resetButton.isEnabled, "nothing to reset before a preview")
        panel.previewButton.performClick(nil)
        await assertEventually("the engine previews the cue") { self.rig.store.previewing.contains(Self.intro) }
        XCTAssertEqual(panel.previewButton.toolTip, loc("timeLoops.stopPreview"))
        XCTAssertTrue(panel.resetButton.isEnabled)
        panel.resetButton.performClick(nil)
        await assertEventually("reset ends the preview") { !self.rig.store.previewing.contains(Self.intro) }
        XCTAssertEqual(panel.previewButton.toolTip, loc("timeLoops.preview"))
        XCTAssertFalse(panel.resetButton.isEnabled)
    }

    /// A preview from the tab's button moves the play line as a play does, and the line goes when
    /// the preview stops.
    func testAPreviewFromTheTabMovesThePlayLineAndStopsWithIt() async throws {
        vc.onTransport = { action in Task { _ = await self.rig.store.transport(action) } }
        await showIntro()
        panel.previewButton.performClick(nil)
        await assertEventually("the engine previews the cue") { self.rig.store.previewing.contains(Self.intro) }
        for seconds in [3.0, 7.0] {
            try await rig.advance(seconds)
            await assertEventually("the preview reports its place") { self.rig.store.shownProgress(Self.intro) != nil }
            let at = try XCTUnwrap(wave.playhead, "the line is drawn while previewing")
            XCTAssertEqual(at, seconds == 3 ? 3 : 10, accuracy: 1.0, "the line is at the preview's place")
        }
        panel.resetButton.performClick(nil)
        await assertEventually("reset ends the preview") { !self.rig.store.previewing.contains(Self.intro) }
        try await rig.advance(1)
        await assertEventually("the line is withdrawn") { self.wave.playhead == nil }
    }

    /// A preview from the tab moves the play line, and the cue list's Duration cell counts with a
    /// green bar as a play's does, the same after the cue has run and stopped; a loaded cue's line
    /// follows its preview and goes back to its loaded point (its cell's paused-coloured bar there)
    /// when the preview stops.
    func testAPreviewFromTheTabMovesThePlayLineAndCountsTheDurationAfterARunAndWhenLoaded() async throws {
        vc.onTransport = { action in Task { _ = await self.rig.store.transport(action) } }
        let list = try await CueListHarness(rig: rig)
        func duration() -> String? { list.cell("duration", Self.intro)?.label.stringValue }
        func bar() -> (fraction: Double, colour: NSColor)? { list.cell("duration", Self.intro)?.progress.progress }
        await showIntro()
        _ = await rig.store.transport(.start(cue: Self.intro))
        await assertEventually("Intro plays") { self.rig.store.cueStates[Self.intro]?.state == .running }
        try await rig.advance(1)
        _ = await rig.store.transport(.hardStop(cue: Self.intro))
        await assertEventually("Intro stops") { self.rig.store.cueStates[Self.intro]?.state == .idle }
        try await rig.advance(1)
        let resting = try XCTUnwrap(duration())
        XCTAssertEqual(resting, CueTime.running(62.5), "the cell reads the duration")

        panel.previewButton.performClick(nil)
        await assertEventually("the engine previews the cue") { self.rig.store.previewing.contains(Self.intro) }
        try await rig.advance(3.5)
        await assertEventually("the line is drawn while previewing") { self.wave.playhead != nil }
        XCTAssertEqual(try XCTUnwrap(wave.playhead), 3.5, accuracy: 1.0, "the line is at the preview's place")
        let counted = try XCTUnwrap(duration().flatMap(CueTime.parse), "the cell counts")
        XCTAssertEqual(counted, 3.5, accuracy: 1.0, "the time the preview has played")
        let fill = try XCTUnwrap(bar(), "a bar while previewing")
        XCTAssertEqual(fill.fraction, 3.5 / 62.5, accuracy: 0.02)
        XCTAssertEqual(fill.colour, .systemGreen)
        panel.resetButton.performClick(nil)
        await assertEventually("reset ends the preview") { !self.rig.store.previewing.contains(Self.intro) }
        try await rig.advance(1)
        await assertEventually("the line is withdrawn") { self.wave.playhead == nil }
        XCTAssertEqual(duration(), resting, "the duration again")
        XCTAssertNil(bar(), "and no bar")

        _ = await rig.store.transport(.load(cue: Self.intro, at: 20))
        await assertEventually("the loaded point's line") { (self.wave.playhead ?? 0) > 19 }
        panel.previewButton.performClick(nil)
        await assertEventually("the engine previews the cue") { self.rig.store.previewing.contains(Self.intro) }
        try await rig.advance(2)
        await assertEventually("the line follows the preview from the cue's start") { (self.wave.playhead ?? 99) < 5 }
        try await rig.advance(2)
        XCTAssertEqual(try XCTUnwrap(wave.playhead), 4, accuracy: 1.0, "still the preview's place")
        XCTAssertEqual(try XCTUnwrap(duration().flatMap(CueTime.parse)), 4, accuracy: 1.0, "the cell counts it")
        panel.resetButton.performClick(nil)
        await assertEventually("reset ends the preview") { !self.rig.store.previewing.contains(Self.intro) }
        try await rig.advance(1)
        await assertEventually("the line is back at the loaded point") { abs((self.wave.playhead ?? 0) - 20) < 0.1 }
        let stand = try XCTUnwrap(bar(), "a loaded cue's bar stands at its loaded point")
        XCTAssertEqual(stand.fraction, 20 / 62.5, accuracy: 0.02)
        XCTAssertEqual(stand.colour, MarkColour.caution, "the paused colour")
    }

    /// The ruler's first label is drawn whole beside the start marker, and no label runs past the view's edge,
    /// idle, while the cue plays, zoomed in and scrolled.
    func testTheRulersFirstLabelIsWholeBesideTheStartMarkerIdlePlayingZoomedAndScrolled() async throws {
        await showIntro()
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 9, weight: .regular)
        ]
        func check(_ what: String) {
            let width: (String) -> CGFloat = { $0.size(withAttributes: attrs).width }
            let marks = wave.rulerMarks(labelWidth: width)
            XCTAssertFalse(marks.isEmpty, what)
            let edge = min(max(wave.scale.x(wave.trimStart), 0.5), wave.bounds.width - 0.5)
            for m in marks {
                guard let at = m.labelX else { continue }
                XCTAssertLessThanOrEqual(at + width(m.text), wave.bounds.width + 0.01, "\(what): \(m.text) is whole")
                let underMarker = at < edge + WaveformView.handleWidth && at + width(m.text) > edge
                XCTAssertFalse(underMarker, "\(what): \(m.text) is beside the marker, not under it")
            }
            if let first = marks.first, first.x < edge + WaveformView.handleWidth, first.x >= 0 {
                XCTAssertNotNil(first.labelX, "\(what): the first label is drawn")
            }
        }
        check("idle")
        panel.showProgress(position: 23)
        check("playing")
        for _ in 0..<5 { pinch(0.5, at: windowPoint(atSeconds: 22)) }
        await peaksSettled()
        check("zoomed")
        for direction: CGFloat in [-1, 1] {
            scroll(
                dx: direction * 100 * wave.bounds.width, precise: true,
                at: windowPoint(atSeconds: panel.visible.start + 1))
            await peaksSettled()
            check("scrolled \(direction)")
        }
        type(panel.startField, "10")
        await assertEventually { self.panel.startTime == 10 }
        check("start trimmed")
    }

    // MARK: The tab

    func testTheTabFollowsIOForAudioCuesOnly() {
        vc.setSelection([Self.intro])
        XCTAssertEqual(
            vc.tabView.tabViewItems.compactMap { $0.identifier as? String },
            ["basics", "triggers", "io", "timeLoops", "levels", "trim", "audioFx"])
        vc.setSelection([TestSnapshots.fade])
        XCTAssertFalse(vc.tabView.tabViewItems.contains { $0.identifier as? String == "timeLoops" })
    }

    /// The waveform is an accessibility element with its name, so VoiceOver and the UI tests reach it.
    func testTheWaveformIsAnAccessibilityElement() {
        vc.setSelection([Self.intro])
        let wave = vc.timeLoops.waveform
        XCTAssertTrue(wave.isAccessibilityElement())
        XCTAssertEqual(wave.accessibilityRole(), .image)
        XCTAssertEqual(wave.accessibilityIdentifier(), "time-loops-waveform")
        XCTAssertEqual(wave.accessibilityLabel(), loc("timeLoops.waveform"))
    }

    /// The peaks are asked for once per file and zoom: back at a zoom already seen, nothing is asked.
    func testPeaksAreFetchedOncePerZoom() async {
        await showIntro()
        let asked = waveformRequests
        XCTAssertGreaterThanOrEqual(asked, 1)
        XCTAssertEqual(wave.peaks?.channels.count, 2)
        XCTAssertEqual(panel.visible.start, 0)
        XCTAssertEqual(panel.visible.end, 62.5)
        panel.zoomIn()
        await panel.loading?.value
        XCTAssertEqual(waveformRequests, asked + 1)
        XCTAssertEqual(panel.visible.end - panel.visible.start, 31.25, accuracy: 1e-9)
        panel.zoomOut()
        XCTAssertEqual(waveformRequests, asked + 1, "the whole file again comes from the cache")
        XCTAssertEqual(wave.peaks?.end, 62.5)
    }

    // MARK: Zoom and pan (AUD-14)

    func testViewportZoomKeepsTheAnchorAndStaysInTheFile() {
        let whole = WaveformViewport(start: 0, end: 60, duration: 60)
        let z = whole.zoomed(by: 0.5, anchor: 0.75)
        XCTAssertEqual(z.start, 22.5, accuracy: 1e-9, "the 45 s point stays three quarters across")
        XCTAssertEqual(z.end, 52.5, accuracy: 1e-9)
        XCTAssertEqual(whole.zoomed(by: 4), whole, "cannot zoom past the whole file")
        let edge = whole.zoomed(by: 0.1, anchor: 1)
        XCTAssertEqual(edge.end, 60, accuracy: 1e-9, "anchored at the right edge, the end stays put")
        let tiny = whole.zoomed(by: 1e-9)
        XCTAssertEqual(tiny.span, WaveformViewport.minSpan, accuracy: 1e-9)
        XCTAssertEqual(whole.zoomed(by: .nan), whole)
        XCTAssertEqual(whole.zoomed(by: -1), whole)
        XCTAssertEqual(WaveformViewport(start: 0, end: 1, duration: 0).zoomed(by: 0.5).span, 0)
    }

    func testViewportPanStopsAtTheFileEnds() {
        let v = WaveformViewport(start: 10, end: 20, duration: 60)
        XCTAssertEqual(v.panned(by: 10).start, 20)
        XCTAssertEqual(v.panned(by: -50).start, 0)
        XCTAssertEqual(v.panned(by: 500).end, 60)
        XCTAssertEqual(v.panned(by: .infinity), v)
        XCTAssertEqual(v.panned(by: 500).span, 10, accuracy: 1e-9)
    }

    /// A panel whose reads are held until the test answers them.
    @MainActor private final class HeldReads {
        var asked: [ModelID] = []
        var held: [CheckedContinuation<Result<WaveformPeaks, EngineError>, Never>] = []
        let panel = TimeLoopsPanel()
        init() {
            panel.loadPeaks = { [unowned self] cue, _, _, _, _ in
                asked.append(cue)
                return await withCheckedContinuation { held.append($0) }
            }
            panel.isActive = true
        }
        func show(_ cue: ModelID, media: String?, duration: Double?) {
            let kind = media.map { JSONValue.object(["media": .string($0)]) } ?? .object([:])
            panel.show(cue: cue, kind: kind, duration: duration)
        }
        func fail(_ i: Int, _ error: EngineError) { held[i].resume(returning: .failure(error)) }
        func answer(_ i: Int, cue: ModelID) {
            let json = """
                {"cue":"\(cue)","duration":10,"start":0,"end":10,"channels":[{"min":[-100],"max":[100]}]}
                """
            // swiftlint:disable:next force_try
            let peaks = try! JSONDecoder().decode(WaveformPeaks.self, from: Data(json.utf8))
            held[i].resume(returning: .success(peaks))
        }
    }

    /// #501: a read out for cue A when B (no file yet) is shown must not draw A's waveform on B.
    func testAReadStillOutForAnotherCueDoesNotLandOnTheCueShown() async {
        let reads = HeldReads()
        let a = TestSnapshots.intro
        let b = TestSnapshots.fade
        reads.show(a, media: "a.wav", duration: 10)
        await settle()
        XCTAssertEqual(reads.asked, [a])
        reads.show(b, media: nil, duration: nil)
        reads.answer(0, cue: a)
        await reads.panel.loading?.value
        XCTAssertNil(reads.panel.waveform.peaks)
    }

    /// A's read held (a stalled disk), B shown: B waits for it, and only then is asked.
    func testOneReadIsOutAtATimeAndTheLatestAskIsMade() async {
        let reads = HeldReads()
        let (a, b, c) = (TestSnapshots.intro, TestSnapshots.fade, TestSnapshots.door)
        reads.show(a, media: "a.wav", duration: 10)
        reads.show(b, media: "b.wav", duration: 10)
        reads.show(c, media: "c.wav", duration: 10)
        await settle()
        XCTAssertEqual(reads.asked, [a], "one read out for the panel")
        reads.answer(0, cue: a)
        await reads.panel.loading?.value
        await assertEventually { reads.asked == [a, c] }
        XCTAssertNil(reads.panel.waveform.peaks, "A's result is not drawn on C")
        reads.answer(1, cue: c)
        await reads.panel.loading?.value
        XCTAssertEqual(reads.panel.waveform.peaks?.cue, c)
    }

    /// The engine refuses a read when too many wait: the cue still shown is asked again, not marked unavailable.
    func testARefusedReadIsAskedAgain() async {
        let reads = HeldReads()
        let a = TestSnapshots.intro
        reads.show(a, media: "a.wav", duration: 10)
        await settle()
        reads.fail(0, .engine(code: .commandRefused, message: "too many waveforms are waiting to be read"))
        await reads.panel.loading?.value
        await assertEventually { reads.asked == [a, a] }
        reads.answer(1, cue: a)
        await reads.panel.loading?.value
        XCTAssertEqual(reads.panel.waveform.peaks?.cue, a)
        XCTAssertNotEqual(reads.panel.waveform.message, loc("timeLoops.unavailable"))
    }

    /// Arrowing through ten Audio cues leaves the last one's waveform drawn, never "unavailable", with
    /// no more than one read out at a time (the engine queues only a few).
    func testArrowingThroughAudioCuesDrawsTheLastWaveform() async throws {
        let ids = (0..<10).map { String(format: "00000000-0000-0000-0000-0000000002%02d", $0) }
        let many = try await Rig.open("Demo") { show in
            try writeWAV(show.appendingPathComponent("media/a.wav"), seconds: 20)
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue,
                    let first = cues.first
                else { return XCTFail("the demo show has no first cue") }
                for (n, id) in ids.enumerated() {
                    var cue = first
                    cue.set("id", .string(id))
                    cue.set("number", .string("A\(n)"))
                    cues.append(cue)
                }
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
            }
        }
        defer { many.client.stop() }
        let inspector = InspectorViewController(store: many.store)
        let box = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        box.isReleasedWhenClosed = false
        box.contentView = inspector.view
        defer { box.orderOut(nil) }
        inspector.setSelection([ModelID(ids[0])])
        inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        inspector.view.layoutSubtreeIfNeeded()
        let panel = inspector.timeLoops
        if panel.waveform.bounds.width < 625 { panel.waveform.setFrameSize(NSSize(width: 625, height: 120)) }
        await assertEventually("durations known") {
            ids.allSatisfy { many.store.mediaDurations[ModelID($0)]?.file != nil }
        }
        var out = 0
        var most = 0
        let real = panel.loadPeaks
        panel.loadPeaks = { cue, a, b, n, partial in
            out += 1
            most = max(most, out)
            let r = await real?(cue, a, b, n, partial) ?? .failure(.notConnected)
            out -= 1
            return r
        }
        for id in ids {
            inspector.setSelection([ModelID(id)])
            await Task.yield()
        }
        let last = ModelID(ids[9])
        await assertEventually("the last cue's waveform is drawn") { panel.waveform.peaks?.cue == last }
        XCTAssertNotEqual(panel.waveform.message, loc("timeLoops.unavailable"))
        XCTAssertLessThanOrEqual(most, 1)
    }

    /// What the drawing held each time the engine gave the start of the waves (W2).
    @MainActor private final class PartialLog {
        var drawn: [(columns: Int, wholeYet: Bool, rightEdge: CGFloat)] = []
    }

    /// W2: Timing & Loops open, a long Audio cue not yet shown is clicked: the waveform area is there
    /// at once, empty and with no words; the waves draw in from the left as the engine reads the file
    /// (the right of them still empty), and the whole waveform then replaces them.
    func testW2WaveformDrawsInAsTheFileIsRead() async throws {
        // A short sound is shown first, so the tab is open; the long one is not yet shown this session.
        let (short, id) = ("00000000-0000-0000-0000-000000000300", "00000000-0000-0000-0000-000000000301")
        let rig = try await Rig.open("Demo") { show in
            try writeWAV(show.appendingPathComponent("media/a.wav"), seconds: 1)
            try writeWAV(show.appendingPathComponent("media/long.wav"), seconds: 20)
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue,
                    let first = cues.first
                else { return XCTFail("the demo show has no first cue") }
                for (n, (cueID, file)) in [(short, "a.wav"), (id, "long.wav")].enumerated() {
                    var cue = first
                    cue.set("id", .string(cueID))
                    cue.set("number", .string("W2\(n)"))
                    var kind = first["kind"] ?? .object([:])
                    let media = kind["media"]?.stringValue ?? "media/a.wav"
                    kind.set("media", .string(media.replacingOccurrences(of: "a.wav", with: file)))
                    cue.set("kind", kind)
                    cues.append(cue)
                }
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
            }
        }
        defer { rig.client.stop() }
        let inspector = InspectorViewController(store: rig.store)
        let box = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        box.isReleasedWhenClosed = false
        box.contentView = inspector.view
        defer { box.orderOut(nil) }
        inspector.setSelection([ModelID(short)])
        inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        inspector.view.layoutSubtreeIfNeeded()
        let panel = inspector.timeLoops
        if panel.waveform.bounds.width < 625 { panel.waveform.setFrameSize(NSSize(width: 625, height: 120)) }
        await assertEventually("durations known") {
            [short, id].allSatisfy { rig.store.mediaDurations[ModelID($0)]?.file != nil }
        }
        await assertEventually("the short sound's waveform is drawn") { panel.waveform.peaks != nil }
        // What the drawing held each time the engine gave the start of the waves.
        let log = PartialLog()
        let real = panel.loadPeaks
        panel.loadPeaks = { cue, a, b, n, partial in
            let hook: @MainActor (WaveformPeaks) -> Void = { p in
                partial(p)
                let d = panel.waveform.currentDrawing()
                log.drawn.append((d.columns.count, panel.waveform.peaks != nil, d.columns.last?.x ?? 0))
            }
            guard let real else { return .failure(.notConnected) }
            return await real(cue, a, b, n, hook)
        }
        inspector.setSelection([ModelID(id)])
        // At once, before any answer: the area is there, empty, with nothing said in it.
        XCTAssertNotNil(panel.waveform.superview)
        XCTAssertFalse(panel.waveform.isHidden)
        XCTAssertNil(panel.waveform.message)
        XCTAssertNil(panel.waveform.peaks)
        XCTAssertTrue(panel.waveform.currentDrawing().columns.isEmpty)
        await assertEventually("the whole waveform replaces the start of it") { panel.waveform.peaks != nil }
        let seen = log.drawn
        XCTAssertFalse(seen.isEmpty, "the engine sent the start of the waves while it read the file")
        XCTAssertTrue(seen.allSatisfy { !$0.wholeYet && $0.columns > 0 }, "each drew some waves, before the whole")
        XCTAssertEqual(seen.map(\.columns), seen.map(\.columns).sorted(), "the waves grow")
        let width = panel.waveform.currentDrawing().rect.width
        XCTAssertTrue(seen.allSatisfy { $0.rightEdge < width - 2 }, "the rest stays empty until it is read")
        let whole = panel.waveform.currentDrawing().columns.count
        XCTAssertGreaterThan(whole, seen.last?.columns ?? whole)
        XCTAssertNil(panel.waveform.partialPeaks)
        XCTAssertNil(panel.waveform.message)
    }

    /// Waits for the peaks of the visible stretch, including a read a later zoom queued behind one.
    private func peaksSettled() async {
        repeat { await panel.loading?.value } while panel.reloadPending
        await assertEventually("peaks for the visible range") {
            self.wave.peaks.map { $0.start == self.panel.visible.start && $0.end == self.panel.visible.end } ?? false
        }
    }

    private var span: Double { panel.visible.end - panel.visible.start }

    private func windowPoint(atSeconds t: Double) -> NSPoint {
        wave.convert(NSPoint(x: wave.scale.x(t), y: WaveformView.rulerHeight + 20), to: nil)
    }

    private func pinch(_ m: CGFloat, at p: NSPoint) {
        let e = GestureEvent()
        e.point = p
        e.mag = m
        wave.magnify(with: e)
    }

    private func scroll(
        dx: CGFloat = 0, dy: CGFloat = 0, precise: Bool, flags: NSEvent.ModifierFlags = [], at p: NSPoint
    ) {
        let e = GestureEvent()
        e.point = p
        e.delta = (dx, dy)
        e.precise = precise
        e.flags = flags
        wave.scrollWheel(with: e)
    }

    private func commandKey(_ chars: String) -> NSEvent? {
        NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0, windowNumber: window.windowNumber,
            context: nil, characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: 0)
    }

    /// The x of the orange trim handle line nearest `x` in the drawn view, or nil: read from the pixels.
    private func drawnHandle(near x: CGFloat) -> CGFloat? {
        guard let rep = try? renderView(wave) else { return nil }
        let scale = CGFloat(rep.pixelsWide) / wave.bounds.width
        let y = Int((WaveformView.rulerHeight + 60) * scale)
        var best: CGFloat?
        for px in 0..<rep.pixelsWide {
            guard let c = rep.colorAt(x: px, y: y)?.usingColorSpace(.sRGB) else { continue }
            // A one-point line between pixels is a blend with the dark wave behind it: red well above blue.
            guard c.redComponent - c.blueComponent > 0.3, c.redComponent > c.greenComponent else { continue }
            let vx = (CGFloat(px) + 0.5) / scale
            if best == nil || abs(vx - x) < abs(best! - x) { best = vx }
        }
        return best
    }

    /// Zoom buttons: two clicks in shrink the span each time with the handles staying on their times
    /// (drawn there), and out returns to the whole file but no further.
    func testZoomButtons() async {
        await showIntro()
        type(panel.startField, "20")
        await assertEventually { self.panel.startTime == 20 }
        type(panel.endField, "50")
        await assertEventually { self.panel.endTime == 50 }
        XCTAssertEqual(span, 62.5, accuracy: 1e-9)
        func handlesDrawnOnTheirTimes() {
            for t in [20.0, 50.0] where t >= panel.visible.start && t <= panel.visible.end {
                let expected = CGFloat((t - panel.visible.start) / span) * wave.bounds.width
                XCTAssertEqual(wave.scale.x(t), expected, accuracy: 0.5)
                XCTAssertEqual(drawnHandle(near: expected) ?? -99, expected, accuracy: 1.5, "handle at \(t) s")
            }
        }
        handlesDrawnOnTheirTimes()
        var spans = [span]
        for _ in 0..<2 {
            fire(panel.zoomInButton)
            await peaksSettled()
            spans.append(span)
            handlesDrawnOnTheirTimes()
        }
        XCTAssertLessThan(spans[1], spans[0])
        XCTAssertLessThan(spans[2], spans[1])
        XCTAssertEqual(panel.startTime, 20)
        XCTAssertEqual(panel.endTime, 50)
        for _ in 0..<4 { fire(panel.zoomOutButton) }
        await peaksSettled()
        XCTAssertEqual(panel.visible.start, 0)
        XCTAssertEqual(panel.visible.end, 62.5, "zoom out stops at the whole file")
        handlesDrawnOnTheirTimes()
    }

    /// Pinch zooms around the pointer: the 45 s point stays under it.
    func testPinchZoomsAroundThePointer() async {
        await showIntro()
        let p = windowPoint(atSeconds: 45)
        let x = wave.convert(p, from: nil).x
        pinch(0.5, at: p)
        XCTAssertLessThan(span, 62.5)
        XCTAssertEqual(wave.scale.seconds(x), 45, accuracy: 0.05, "45 s still under the pointer")
        pinch(0.5, at: p)
        XCTAssertEqual(wave.scale.seconds(x), 45, accuracy: 0.05)
        await peaksSettled()
        pinch(-0.5, at: p)
        pinch(-0.5, at: p)
        pinch(-0.5, at: p)
        await peaksSettled()
        XCTAssertEqual(span, 62.5, accuracy: 1e-9, "pinching in returns to, and stops at, the whole file")
    }

    func testOptionScrollZooms() async {
        await showIntro()
        let p = windowPoint(atSeconds: 45)
        let x = wave.convert(p, from: nil).x
        scroll(dy: 30, precise: true, flags: .option, at: p)
        let zoomedIn = span
        XCTAssertLessThan(zoomedIn, 62.5)
        XCTAssertEqual(wave.scale.seconds(x), 45, accuracy: 0.05)
        scroll(dy: -30, precise: true, flags: .option, at: p)
        XCTAssertGreaterThan(span, zoomedIn)
        let before = span
        final class Spy: NSResponder {
            var scrolls = 0
            override func scrollWheel(with event: NSEvent) { scrolls += 1 }
        }
        let spy = Spy()
        spy.nextResponder = wave.nextResponder
        wave.nextResponder = spy
        scroll(dy: 30, precise: true, at: p)
        XCTAssertEqual(span, before, "without Option a vertical trackpad scroll does not zoom")
        XCTAssertEqual(spy.scrolls, 1, "it goes on to the next responder, as a scroll does")
        await peaksSettled()
    }

    func testMouseWheelZooms() async {
        await showIntro()
        let p = windowPoint(atSeconds: 45)
        scroll(dy: 1, precise: false, at: p)
        let zoomedIn = span
        XCTAssertLessThan(zoomedIn, 62.5)
        scroll(dy: -1, precise: false, at: p)
        XCTAssertGreaterThan(span, zoomedIn)
        await peaksSettled()
    }

    func testKeyboardZoom() async {
        await showIntro()
        XCTAssertFalse(window.performKeyEquivalent(with: commandKey("=")!), "ignored while the waveform is not focused")
        XCTAssertEqual(span, 62.5)
        click(atSeconds: 30)
        XCTAssertTrue(window.firstResponder === wave, "a click on the waveform focuses it")
        XCTAssertTrue(window.performKeyEquivalent(with: commandKey("=")!))
        XCTAssertEqual(span, 31.25, accuracy: 1e-9)
        XCTAssertTrue(window.performKeyEquivalent(with: commandKey("-")!))
        XCTAssertEqual(span, 62.5, accuracy: 1e-9)
        await peaksSettled()
    }

    /// Hands `event` to the view under it, as the window does for a window that is key. The test
    /// host is not the active app, so no window here is key and `sendEvent` would take a first
    /// click for activation only (the test below that sends one that way).
    private func deliver(_ event: NSEvent) {
        guard let content = window.contentView,
            let target = content.hitTest(content.convert(event.locationInWindow, from: nil))
        else { return XCTFail("nothing under the pointer") }
        switch event.type {
        case .leftMouseDown: target.mouseDown(with: event)
        case .leftMouseDragged: target.mouseDragged(with: event)
        default: target.mouseUp(with: event)
        }
    }

    private func mouse(_ type: NSEvent.EventType, atSeconds t: Double) -> NSEvent {
        NSEvent.mouseEvent(
            with: type, location: windowPoint(atSeconds: t), modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
    }

    private func click(atSeconds t: Double) {
        deliver(mouse(.leftMouseDown, atSeconds: t))
        deliver(mouse(.leftMouseUp, atSeconds: t))
    }

    /// A click that only brings the window forward moves no handle and places no insertion point.
    func testAClickThatBringsTheWindowForwardMovesNoHandle() async {
        await showIntro()
        XCTAssertFalse(window.isKeyWindow, "the test host is not active, so this click only activates")
        window.sendEvent(mouse(.leftMouseDown, atSeconds: 0.2))
        window.sendEvent(mouse(.leftMouseDragged, atSeconds: 10))
        window.sendEvent(mouse(.leftMouseUp, atSeconds: 10))
        XCTAssertNil(wave.dragging)
        XCTAssertEqual(panel.startField.stringValue, "00:00.000")
        XCTAssertTrue(kinds.isEmpty)
        XCTAssertNil(wave.insertion)
    }

    /// A real mouse-down on a trim handle still takes it, and the drag moves the trim.
    func testAHandleStillDragsAfterTheWaveformTakesFocus() async {
        await showIntro()
        deliver(mouse(.leftMouseDown, atSeconds: 0.2))
        XCTAssertTrue(window.firstResponder === wave)
        XCTAssertEqual(wave.dragging, .start)
        deliver(mouse(.leftMouseDragged, atSeconds: 10))
        deliver(mouse(.leftMouseUp, atSeconds: 10))
        await assertEventually { self.kinds.last?["start_time"] == .double(10) }
        XCTAssertEqual(panel.startField.stringValue, "00:10.000")
    }

    /// Zoomed to 0-10 s, a horizontal scroll moves along the file to 20-30 s, and stops at both ends.
    func testPanWhenZoomed() async {
        await showIntro()
        panel.zoom(by: 10 / 62.5, anchor: 0)
        await peaksSettled()
        XCTAssertEqual(panel.visible.start, 0, accuracy: 1e-9)
        XCTAssertEqual(panel.visible.end, 10, accuracy: 1e-9)
        let p = windowPoint(atSeconds: 5)
        let width = wave.bounds.width
        // Content follows the fingers: dragging it left moves the view later in the file.
        scroll(dx: -2 * width, precise: true, at: p)
        XCTAssertEqual(panel.visible.start, 20, accuracy: 1e-9)
        XCTAssertEqual(panel.visible.end, 30, accuracy: 1e-9)
        await peaksSettled()
        scroll(dx: -100 * width, precise: true, at: p)
        XCTAssertEqual(panel.visible.end, 62.5, accuracy: 1e-9, "stops at the end of the file")
        XCTAssertEqual(span, 10, accuracy: 1e-9)
        scroll(dx: 100 * width, precise: true, at: p)
        XCTAssertEqual(panel.visible.start, 0, accuracy: 1e-9, "stops at the start of the file")
        // Shift + mouse wheel pans too (up is earlier, as the content follows the wheel).
        scroll(dx: 0, dy: -10, precise: false, flags: .shift, at: p)
        XCTAssertGreaterThan(panel.visible.start, 0)
        XCTAssertEqual(span, 10, accuracy: 1e-9)
        await peaksSettled()
    }

    /// A pinch asks for peaks many times a second: only one read is out at a time.
    func testAPinchReadsPeaksOneAtATime() async {
        await showIntro()
        let before = waveformRequests
        let p = windowPoint(atSeconds: 30)
        for _ in 0..<10 { pinch(0.1, at: p) }
        await peaksSettled()
        XCTAssertLessThanOrEqual(waveformRequests - before, 3)
    }

    // MARK: Trims

    /// AUD-11: dragging the start handle shows the time as it moves and sends one edit when let go.
    func testDraggingTheStartHandleSendsTheStartTime() async {
        await showIntro()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0) + 2))
        wave.drag(toX: wave.scale.x(10))
        XCTAssertEqual(panel.startField.stringValue, "00:10.000")
        XCTAssertTrue(kinds.isEmpty, "nothing is sent mid-drag")
        wave.endDrag()
        await assertEventually { self.kinds.count == 1 }
        XCTAssertEqual(kinds.last?["start_time"], .double(10))
        XCTAssertNil(kinds.last?["end_time"], "the rest of the kind is not sent")
        XCTAssertNil(kinds.last?["media"])
        await assertEventually("the model answers") {
            normalised(self.rig.store.model?.cue(Self.intro)?.raw["kind"]?["start_time"]) == .double(10)
        }
    }

    /// The end handle trims the end; dragged back to the file's end it clears the trim (null).
    func testDraggingTheEndHandleSetsAndClearsTheEndTime() async {
        await showIntro()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(62.5) - 1))
        wave.drag(toX: wave.scale.x(30))
        wave.endDrag()
        await assertEventually { self.kinds.count == 1 }
        XCTAssertEqual(kinds.last?["end_time"], .double(30))
        await assertEventually { self.wave.trimEnd == 30 }
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(30)))
        wave.drag(toX: wave.scale.x(80))
        wave.endDrag()
        await assertEventually { self.kinds.count == 2 }
        XCTAssertEqual(kinds.last?["end_time"], .null)
    }

    /// A handle cannot pass the other (core keeps 0.05 s between them), nor leave the file.
    func testHandlesStayInTheFileAndApart() async {
        await showIntro()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0)))
        wave.drag(toX: wave.scale.x(100))
        XCTAssertEqual(wave.trimStart, 62.45, accuracy: 1e-9)
        wave.drag(toX: -50)
        XCTAssertEqual(wave.trimStart, 0)
        wave.endDrag()
        XCTAssertTrue(kinds.isEmpty, "back where it started: nothing to send")
        XCTAssertFalse(wave.beginDrag(atX: wave.scale.x(30)), "no handle there")
    }

    /// SM-01: in Show Mode the handles do not move and nothing is sent.
    func testShowModeLocksTheHandlesAndFields() async {
        await showIntro()
        vc.isLocked = true
        XCTAssertFalse(wave.beginDrag(atX: wave.scale.x(0)))
        XCTAssertFalse(panel.startField.isEnabled)
        XCTAssertFalse(panel.loopRadio.isEnabled)
        type(panel.startField, "5")
        XCTAssertTrue(kinds.isEmpty)
    }

    /// Typed trims: a time sends it; one that would leave less than 0.05 s is refused with a message.
    func testTypedTrims() async {
        await showIntro()
        type(panel.startField, "5")
        await assertEventually { self.kinds.count == 1 }
        XCTAssertEqual(kinds.last?["start_time"], .double(5))
        await assertEventually { self.panel.startTime == 5 }
        await answered()
        type(panel.endField, "4")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.trim"))
        XCTAssertEqual(panel.endField.stringValue, "01:02.500", "the file's end is shown again")
        type(panel.endField, "1:00")
        await assertEventually { self.kinds.count == 2 }
        XCTAssertEqual(kinds.last?["end_time"], .double(60))
        XCTAssertNil(kinds.last?["start_time"], "only the edited field is sent")
        await assertEventually("built on the previous edit") {
            normalised(self.modelKind)?["start_time"] == .double(5)
                && normalised(self.modelKind)?["end_time"] == .double(60)
        }
        type(panel.startField, "1,5")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.time"))
        XCTAssertEqual(kinds.count, 2)
    }

    // MARK: Loops

    /// AUD-12: Play N times sends the count; Loop until devamped sends 0; Play again restores N.
    func testPlayCountAndInfiniteLoop() async {
        await showIntro()
        XCTAssertEqual(panel.playRadio.state, .on)
        type(panel.countField, "3")
        await assertEventually { self.kinds.count == 1 }
        XCTAssertEqual(kinds.last?["last_slice_play_count"], .double(3))
        type(panel.countField, "0")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.count"))
        panel.loopRadio.state = .on
        fire(panel.loopRadio)
        await assertEventually { self.kinds.count == 2 }
        XCTAssertEqual(kinds.last?["last_slice_play_count"], .double(0))
        await assertEventually { self.panel.loopRadio.state == .on && !self.panel.countField.isEnabled }
        await answered()
        panel.playRadio.state = .on
        fire(panel.playRadio)
        await assertEventually { self.kinds.count == 3 }
        XCTAssertEqual(kinds.last?["last_slice_play_count"], .double(3), "Play restores the count it had")
    }

    private func frame(_ v: NSView) -> NSRect { vc.view.convert(v.bounds, from: v) }

    /// Flow: at the inspector's narrowest, the play and infinite rows (choice, count field, infinity mark) stay
    /// on one line each, whole, inside the inspector and clear of each other, for an Audio cue, a Video cue
    /// and the several-cue tab with a mixed count.
    func testAtTheInspectorsNarrowestTheSelectorRowsAreWholeAndClear() async {
        await showIntro()
        window.setContentSize(NSSize(width: 10, height: 300))  // the layout's own least width wins
        vc.view.layoutSubtreeIfNeeded()
        let least = max(vc.view.fittingSize.width, 10)
        window.setContentSize(NSSize(width: least, height: 300))
        vc.view.layoutSubtreeIfNeeded()
        func check(
            _ what: String, play: NSButton, loop: NSButton, count: NSTextField, mark: NSTextField,
            in host: NSView? = nil
        ) {
            let host = host ?? vc.view
            func frame(_ v: NSView) -> NSRect { host.convert(v.bounds, from: v) }
            let (p, l, c, m) = (frame(play), frame(loop), frame(count), frame(mark))
            for (name, f) in [("play", p), ("loop", l), ("count", c), ("mark", m)] {
                XCTAssertTrue(host.bounds.contains(f), "\(what) \(name) \(f) inside \(host.bounds)")
            }
            XCTAssertGreaterThanOrEqual(c.minX, p.maxX - 1, "\(what): the count is right of Play, no overlap")
            XCTAssertGreaterThanOrEqual(m.minX, l.maxX - 1, "\(what): the mark is right of the loop choice")
            XCTAssertEqual(c.midY, p.midY, accuracy: 3, "\(what): one line")
            XCTAssertEqual(m.midY, l.midY, accuracy: 3, "\(what): one line")
            XCTAssertFalse(p.intersects(l), "\(what): the rows do not overlap")
            XCTAssertGreaterThanOrEqual(p.width + 0.5, play.fittingSize.width, "\(what): Play not cut")
            XCTAssertGreaterThanOrEqual(l.width + 0.5, loop.fittingSize.width, "\(what): Loop not cut")
            XCTAssertGreaterThanOrEqual(c.width, 30, "\(what): the field shows its number")
        }
        check("Audio", play: panel.playRadio, loop: panel.loopRadio, count: panel.countField, mark: panel.loopMark)
        let cue = Self.intro
        let kind = rig.store.model?.cue(cue)?.raw["kind"] ?? .null
        panel.show(cue: cue, kind: kind, duration: 10, media: .movie(track: nil))
        vc.view.layoutSubtreeIfNeeded()
        check("Video", play: panel.playRadio, loop: panel.loopRadio, count: panel.countField, mark: panel.loopMark)
        // The several-cue tab, hosted at the same width (its tab exists only for a several-cue selection).
        let b = BatchPlayControls()
        b.show(counts: [.times(2), .times(3)])
        let host = NSView(frame: NSRect(x: 0, y: 0, width: least, height: 300))
        b.view.translatesAutoresizingMaskIntoConstraints = false
        host.addSubview(b.view)
        NSLayoutConstraint.activate([
            b.view.leadingAnchor.constraint(equalTo: host.leadingAnchor, constant: 12),
            b.view.topAnchor.constraint(equalTo: host.topAnchor, constant: 12),
        ])
        host.layoutSubtreeIfNeeded()
        XCTAssertEqual(b.countField.stringValue, "", "mixed")
        check(
            "Several", play: b.playRadio, loop: b.loopRadio, count: b.countField, mark: b.loopMark, in: host)
    }

    /// Flow: an Audio cue's tab has two choices in a column under Start and End, the count field beside the
    /// first (1, chosen) and the infinity mark, with no field, beside the second (not chosen); a Video cue's
    /// tab has the same pair.
    func testTheTabShowsAPlayChoiceWithItsCountAndAnInfiniteLoopChoiceWithItsMarkInAColumn() async {
        await showIntro()
        let (play, loop) = (frame(panel.playRadio), frame(panel.loopRadio))
        XCTAssertEqual(play.minX, loop.minX, accuracy: 0.5, "one column")
        XCTAssertLessThan(loop.midY, play.midY, "the infinite choice is under the play choice")
        XCTAssertGreaterThan(frame(panel.countField).minX, play.maxX - 1, "the count is right of its choice")
        XCTAssertEqual(frame(panel.countField).midY, play.midY, accuracy: 3)
        XCTAssertEqual(frame(panel.loopMark).midY, loop.midY, accuracy: 3)
        XCTAssertEqual(frame(panel.loopMark).midX, frame(panel.countField).midX, accuracy: 1, "in the count's column")
        XCTAssertEqual(panel.loopMark.stringValue, "\u{221E}")
        XCTAssertFalse(panel.loopMark.isEditable, "the mark is no field")
        XCTAssertLessThan(frame(panel.endField).midY, frame(panel.startField).midY)
        XCTAssertLessThan(play.midY, frame(panel.endField).midY, "under Start and End")
        XCTAssertEqual(panel.playRadio.state, .on)
        XCTAssertEqual(panel.loopRadio.state, .off)
        XCTAssertEqual(panel.countField.stringValue, "1")
        XCTAssertTrue(panel.countField.isEnabled)
        // A movie's tab is the same pair.
        let cue = Self.intro
        let kind = rig.store.model?.cue(cue)?.raw["kind"] ?? .null
        panel.show(cue: cue, kind: kind, duration: 10, media: .movie(track: nil))
        vc.view.layoutSubtreeIfNeeded()
        XCTAssertFalse(panel.playRadio.isHidden || panel.loopRadio.isHidden || panel.countField.isHidden)
        XCTAssertEqual(panel.playRadio.state, .on)
        XCTAssertEqual(panel.loopRadio.state, .off)
    }

    /// Flow: a count of 3 typed into the field is sent and shown, one Undo gives back 1; a 0, a negative number,
    /// a fraction, a letter, an empty field, or a number past the most is refused with a line and the count stays.
    func testTypingACountSendsItAndRefusalsKeepTheCountWithALine() async {
        await showIntro()
        type(panel.countField, "3")
        await assertEventually { self.kinds.count == 1 }
        await answered()
        XCTAssertEqual(kinds.last?["last_slice_play_count"], .double(3))
        XCTAssertEqual(panel.countField.stringValue, "3")
        for bad in ["0", "-2", "1.5", "x", "", "1000001", "99999999999999999999"] {
            vc.messageLabel.stringValue = ""
            type(panel.countField, bad)
            XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.count"), "refused: '\(bad)'")
            XCTAssertEqual(panel.countField.stringValue, "3", "the count stays after '\(bad)'")
        }
        XCTAssertEqual(kinds.count, 1, "nothing was sent for them")
        type(panel.countField, "1000000")
        await assertEventually { self.kinds.count == 2 }
        await answered()
        XCTAssertEqual(panel.countField.stringValue, "1000000")
        _ = await rig.store.undo()
        await assertEventually("one Undo gives back 3") { self.panel.countField.stringValue == "3" }
        _ = await rig.store.undo()
        await assertEventually("and 1") { self.panel.countField.stringValue == "1" }
    }

    /// Flow: the infinite choice greys the field but keeps its number; the first choice restores the count;
    /// undo and redo of the choice and of the count move the choices and the field together.
    func testTheInfiniteChoiceGreysTheFieldKeepingItsNumberAndUndoRedoMoveChoiceAndFieldTogether() async {
        await showIntro()
        type(panel.countField, "3")
        await assertEventually { self.kinds.count == 1 }
        await answered()
        panel.loopRadio.state = .on
        fire(panel.loopRadio)
        await assertEventually { self.panel.loopRadio.state == .on && !self.panel.countField.isEnabled }
        await answered()
        XCTAssertEqual(panel.playRadio.state, .off, "exactly one is chosen")
        XCTAssertEqual(panel.countField.stringValue, "3", "the number is kept, greyed")
        panel.playRadio.state = .on
        fire(panel.playRadio)
        await assertEventually { self.panel.playRadio.state == .on && self.panel.countField.isEnabled }
        await answered()
        XCTAssertEqual(panel.countField.stringValue, "3", "the count is restored")
        XCTAssertEqual(kinds.last?["last_slice_play_count"], .double(3))
        _ = await rig.store.undo()
        await assertEventually("undo of the choice") {
            self.panel.loopRadio.state == .on && !self.panel.countField.isEnabled
        }
        XCTAssertEqual(panel.playRadio.state, .off)
        _ = await rig.store.redo()
        await assertEventually("redo of the choice") {
            self.panel.playRadio.state == .on && self.panel.countField.isEnabled
        }
        XCTAssertEqual(panel.countField.stringValue, "3")
        for _ in 0..<3 {
            _ = await rig.store.undo()
            await answered()
        }
        await assertEventually("undo of the count") {
            self.panel.playRadio.state == .on && self.panel.countField.stringValue == "1"
        }
    }

    /// Flow: saved, closed and reopened, the count 3 and the infinite choice come back as set.
    func testTheCountAndTheInfiniteChoiceComeBackAfterSaveAndReopen() async throws {
        await showIntro()
        type(panel.countField, "3")
        await assertEventually { self.kinds.count == 1 }
        await answered()
        guard case .success = await rig.store.save(), let path = rig.store.document?.path,
            let doc = rig.client.workspace
        else { return XCTFail("saved") }
        _ = await rig.testEngine.app.send({ .close(id: $0, doc: doc, discardChanges: true) })
        let reopened = Rig(engine: rig.testEngine, workspace: try await rig.testEngine.open(path: path))
        guard await reopened.connect() else { return XCTFail("connect") }
        defer { reopened.client.stop() }
        let kind = reopened.store.model?.cue(Self.intro)?.raw["kind"]
        XCTAssertEqual(kind?["last_slice_play_count"]?.doubleValue, 3)
        let other = InspectorViewController(store: reopened.store)
        other.setSelection([Self.intro])
        other.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        XCTAssertEqual(other.timeLoops.countField.stringValue, "3")
        XCTAssertEqual(other.timeLoops.playRadio.state, .on)
        // Endless is stored as 0 and shows as the infinite choice.
        other.timeLoops.loopRadio.state = .on
        _ = other.timeLoops.loopRadio.target?.perform(other.timeLoops.loopRadio.action, with: other.timeLoops.loopRadio)
        await assertEventually("endless sent") {
            reopened.store.model?.cue(Self.intro)?.raw["kind"]?["last_slice_play_count"]?.doubleValue == 0
        }
        guard case .success = await reopened.store.save() else { return XCTFail("saved") }
        _ = await rig.testEngine.app.send({ .close(id: $0, doc: reopened.client.workspace, discardChanges: true) })
        let again = Rig(engine: rig.testEngine, workspace: try await rig.testEngine.open(path: path))
        guard await again.connect() else { return XCTFail("connect") }
        defer { again.client.stop() }
        let third = InspectorViewController(store: again.store)
        third.setSelection([Self.intro])
        third.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        XCTAssertEqual(third.timeLoops.loopRadio.state, .on)
        XCTAssertFalse(third.timeLoops.countField.isEnabled)
        XCTAssertEqual(again.store.model?.cue(Self.intro)?.raw["kind"]?["last_slice_play_count"]?.doubleValue, 0)
    }

    // MARK: Rate and pitch (AUD-13)

    private func rateEvent(_ type: NSEvent.EventType, dy: CGFloat) throws -> NSEvent {
        let f = panel.rateField
        let p = f.convert(NSPoint(x: f.bounds.midX, y: f.bounds.midY), to: nil)
        return try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: NSPoint(x: p.x, y: p.y + dy), modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
    }

    /// Flow "Rate field and Preserve pitch are on the tab": the row under the timeline holds a rate field
    /// reading 1 and an unticked keep-pitch box, before the built-in fades and level with them; an
    /// Audio cue has no keep-last-frame box.
    func testRateFieldAndPreservePitchAreOnTheTab() async {
        await showIntro()
        vc.view.layoutSubtreeIfNeeded()
        XCTAssertEqual(panel.rateField.stringValue, "1")
        XCTAssertEqual(panel.pitchCheck.state, .off)
        XCTAssertTrue(panel.rateField.isEnabled)
        XCTAssertTrue(panel.pitchCheck.isEnabled)
        XCTAssertTrue(panel.holdCheck.isHidden)
        let (rate, pitch, fades) = (frame(panel.rateField), frame(panel.pitchCheck), frame(panel.fadeCheck))
        XCTAssertLessThanOrEqual(rate.maxX, pitch.minX, "the rate, then the pitch box")
        XCTAssertLessThanOrEqual(pitch.maxX, fades.minX, "then the built-in fades")
        XCTAssertEqual(rate.midY, fades.midY, accuracy: 3, "on one row")
        XCTAssertLessThanOrEqual(rate.maxY, frame(wave).minY + 0.5, "under the timeline")
        XCTAssertGreaterThanOrEqual(rate.minX, frame(wave).minX - 0.5, "in the timeline's column")
        XCTAssertLessThanOrEqual(frame(panel.fadeCurvePopup).maxX, vc.view.bounds.maxX, "the row is whole")
    }

    /// Flow "Faster and slower, pitch follows" (the app's part): a typed rate goes to the engine and its
    /// lengths come back at that rate, the Basics duration with them; a drag up the field raises the
    /// rate live, one undo step for the drag; the keep-pitch box sends its setting.
    func testFasterAndSlowerPitchFollows() async throws {
        await showIntro()
        for (typed, shown, long) in [("2", "2", 31.25), ("0.5", "0.5", 125.0), ("1", "1", 62.5)] {
            type(panel.rateField, typed)
            await assertEventually("rate \(typed) in the engine") {
                PlaybackRate.of(self.modelKind?["rate"]) == Double(shown)
                    && self.rig.store.mediaDurations[Self.intro]?.duration == long
            }
            await answered()
            XCTAssertEqual(panel.rateField.stringValue, shown)
            XCTAssertEqual(kinds.last?.objectValue?.keys.sorted(), ["rate"], "only the rate is sent")
        }
        vc.tabView.selectTabViewItem(withIdentifier: "basics")
        type(panel.rateField, "2")
        await assertEventually("the Basics duration is the time it takes") {
            self.vc.durationField.stringValue == CueTime.precise(31.25)
        }
        vc.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        await answered()

        // A drag up of 50 points: a rate of 2.5, sent as it moves and kept as one undo step.
        let sentBefore = kinds.count
        panel.rateField.mouseDown(with: try rateEvent(.leftMouseDown, dy: 0))
        for dy in [10.0, 30.0, 50.0] { panel.rateField.mouseDragged(with: try rateEvent(.leftMouseDragged, dy: dy)) }
        XCTAssertEqual(panel.rateField.stringValue, "2.5", "the field follows the drag")
        panel.rateField.mouseUp(with: try rateEvent(.leftMouseUp, dy: 50))
        await assertEventually("the dragged rate in the engine") { PlaybackRate.of(self.modelKind?["rate"]) == 2.5 }
        await answered()
        XCTAssertGreaterThan(kinds.count, sentBefore + 1, "sent as it moved")
        _ = await rig.store.undo()
        await assertEventually("one undo takes the whole drag back") {
            PlaybackRate.of(self.modelKind?["rate"]) == 2 && self.panel.rateField.stringValue == "2"
        }

        panel.pitchCheck.state = .on
        fire(panel.pitchCheck)
        await assertEventually("kept pitch in the engine") { self.modelKind?["preserve_pitch"] == .bool(true) }
        XCTAssertEqual(kinds.last?["preserve_pitch"], .bool(true))
        XCTAssertEqual(panel.pitchCheck.state, .on)
    }

    /// Flow "A bad rate is refused": below 0.03 is held at 0.03 and above 33 at 33, as the engine holds them;
    /// zero, a negative, a word or nothing put the cue's rate back with a line saying why, and send nothing.
    func testABadRateIsRefused() async {
        await showIntro()
        type(panel.rateField, "0.01")
        await assertEventually("held at the least") { PlaybackRate.of(self.modelKind?["rate"]) == 0.03 }
        await answered()
        XCTAssertEqual(panel.rateField.stringValue, "0.03")
        type(panel.rateField, "40")
        await assertEventually("held at the most") { PlaybackRate.of(self.modelKind?["rate"]) == 33 }
        await answered()
        XCTAssertEqual(panel.rateField.stringValue, "33")
        let sent = kinds.count
        for bad in ["0", "-2", "abc", "", "1e3", "inf", "nan", "1.2.3", "."] {
            vc.messageLabel.stringValue = ""
            type(panel.rateField, bad)
            XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.rate"), "refused: '\(bad)'")
            XCTAssertEqual(panel.rateField.stringValue, "33", "the rate stays after '\(bad)'")
        }
        XCTAssertEqual(kinds.count, sent, "nothing was sent for them")
        // The engine holds a rate sent past the ends as the field does, and refuses one of 0.
        _ = await rig.store.send(command: .setProperty(Self.intro, .kindFields(["rate": .double(0.001)])))
        await assertEventually("held by the engine") { PlaybackRate.of(self.modelKind?["rate"]) == 0.03 }
        guard case .failure = await rig.store.send(command: .setProperty(Self.intro, .kindFields(["rate": .double(0)])))
        else { return XCTFail("a rate of 0 is refused") }
        XCTAssertEqual(PlaybackRate.of(modelKind?["rate"]), 0.03)
        await assertEventually("the field shows the engine's rate") { self.panel.rateField.stringValue == "0.03" }
    }

    /// Flow "The list shows how long the cue really takes": the cue list's Duration cell and the engine's
    /// length follow the rate, with the play count and the trims; pre-wait is not scaled; undo and redo
    /// bring rate and length back together.
    func testTheListShowsHowLongTheCueReallyTakes() async throws {
        let list = try await CueListHarness(rig: rig)
        func cell() -> String? { list.cell("duration", Self.intro)?.label.stringValue }
        await showIntro()
        type(panel.rateField, "2")
        await assertEventually("half as long") { cell() == CueTime.running(31.25) }
        await answered()
        type(panel.rateField, "0.5")
        await assertEventually("twice as long") { cell() == CueTime.running(125) }
        await answered()
        type(panel.rateField, "2")
        await answered()
        type(panel.countField, "3")
        await assertEventually("three plays at 2") { cell() == CueTime.running(93.75) }
        await answered()
        type(panel.countField, "1")
        await answered()
        type(panel.endField, "10")
        await assertEventually("the cropped length over the rate") { cell() == CueTime.running(5) }
        await answered()
        XCTAssertEqual(list.cell("preWait", Self.intro)?.label.stringValue, CueTime.running(0), "pre-wait unscaled")
        _ = await rig.store.undo()  // the end time
        _ = await rig.store.undo()  // the count back to 1
        _ = await rig.store.undo()  // the count of 3
        _ = await rig.store.undo()  // the rate of 2
        await assertEventually("rate and length back together") {
            PlaybackRate.of(self.modelKind?["rate"]) == 0.5 && cell() == CueTime.running(125)
        }
        _ = await rig.store.redo()
        await assertEventually("and redone together") {
            PlaybackRate.of(self.modelKind?["rate"]) == 2 && cell() == CueTime.running(31.25)
        }
    }

    /// Flow "Narrow window and Show Mode" (Show Mode): the rate field and the keep-pitch box are locked as the
    /// trims are; typing, a drag or a click changes nothing; out of Show Mode they work again.
    func testInShowModeTheRateAndPitchAreLocked() async throws {
        await showIntro()
        vc.isLocked = true
        XCTAssertFalse(panel.rateField.isEnabled)
        XCTAssertFalse(panel.pitchCheck.isEnabled)
        type(panel.rateField, "2")
        panel.pitchCheck.state = .on
        fire(panel.pitchCheck)
        panel.rateField.mouseDown(with: try rateEvent(.leftMouseDown, dy: 0))
        panel.rateField.mouseDragged(with: try rateEvent(.leftMouseDragged, dy: 40))
        panel.rateField.mouseUp(with: try rateEvent(.leftMouseUp, dy: 40))
        XCTAssertTrue(kinds.isEmpty, "nothing sent in Show Mode")
        XCTAssertEqual(PlaybackRate.of(modelKind?["rate"]), 1)
        vc.isLocked = false
        XCTAssertTrue(panel.rateField.isEnabled)
        XCTAssertTrue(panel.pitchCheck.isEnabled)
    }

    /// Flow "Narrow window and Show Mode" (the narrow inspector): at the least window the rate field and the
    /// keep-pitch box are whole inside the inspector, clear of the built-in fades.
    func testAtTheLeastWindowTheRateAndPitchAreWhole() async {
        await showIntro()
        window.setContentSize(NSSize(width: 800, height: 180))
        vc.view.layoutSubtreeIfNeeded()
        let bounds = vc.view.bounds
        for v in [panel.rateField, panel.pitchCheck, panel.fadeCheck, panel.fadeCurvePopup] as [NSView] {
            XCTAssertTrue(bounds.contains(frame(v)), "\(v) inside \(bounds): \(frame(v))")
            XCTAssertGreaterThanOrEqual(v.frame.width, v.fittingSize.width - 0.5, "\(v) is not squeezed")
        }
        XCTAssertLessThanOrEqual(frame(panel.pitchCheck).maxX, frame(panel.fadeCheck).minX)
    }

    /// Flow "Save, reopen, copy" (save and reopen): rate 1.5 with the pitch kept come back after a save and a
    /// reopen, on the tab and in the engine.
    func testSaveReopenCopyKeepsTheRateAndThePitch() async throws {
        await showIntro()
        type(panel.rateField, "1.5")
        panel.pitchCheck.state = .on
        fire(panel.pitchCheck)
        await assertEventually { self.modelKind?["preserve_pitch"] == .bool(true) }
        await answered()
        guard case .success = await rig.store.save(), let path = rig.store.document?.path,
            let doc = rig.client.workspace
        else { return XCTFail("saved") }
        _ = await rig.testEngine.app.send({ .close(id: $0, doc: doc, discardChanges: true) })
        let reopened = Rig(engine: rig.testEngine, workspace: try await rig.testEngine.open(path: path))
        guard await reopened.connect() else { return XCTFail("connect") }
        defer { reopened.client.stop() }
        let kind = reopened.store.model?.cue(Self.intro)?.raw["kind"]
        XCTAssertEqual(kind?["rate"]?.doubleValue, 1.5)
        XCTAssertEqual(kind?["preserve_pitch"], .bool(true))
        let other = InspectorViewController(store: reopened.store)
        other.setSelection([Self.intro])
        other.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        XCTAssertEqual(other.timeLoops.rateField.stringValue, "1.5")
        XCTAssertEqual(other.timeLoops.pitchCheck.state, .on)
    }

    /// A looping cue's pass times are the file's over the rate: at 2 a 10 s slice passes in 5 s, at 0.5 in
    /// 20 s; the share of the pass gone is the same whatever the rate.
    func testLoopPassTimesFollowTheRate() throws {
        var kind = TestSnapshots.audioKind("a.wav")
        kind.set("end_time", .double(10))
        kind.set("last_slice_play_count", .int(0))
        let looping = try Cue(json: TestSnapshots.cueJSON(id: Self.intro.raw, number: nil, name: "", kind: kind))
        let p = ProgressItem(cue: Self.intro, elapsed: 14, remaining: nil, position: 4)
        for (rate, gone, length) in [(1.0, 4.0, 10.0), (2.0, 2.0, 5.0), (0.5, 8.0, 20.0)] {
            let pass = try XCTUnwrap(LoopPass.of(looping, p, fileDuration: 62.5, rate: rate))
            XCTAssertEqual(pass.gone, gone, accuracy: 1e-9, "rate \(rate)")
            XCTAssertEqual(pass.length, length, accuracy: 1e-9, "rate \(rate)")
        }
        let odd = try XCTUnwrap(LoopPass.of(looping, p, fileDuration: 62.5, rate: .nan))
        XCTAssertEqual(odd.length, 10, "a rate that is no number counts as 1")
    }

    /// The rate read from a cue's progress: taken once two reports agree, held through a pause, a loop's seam,
    /// a seek and a skipped slice (each moves the file's place by itself), and following a glide.
    func testTheRateIsReadFromTheProgress() {
        var g = RateGauge(seed: 0.5)
        XCTAssertEqual(g.rate, 0.5, "the rate the run started with until it is read")
        g.take(elapsed: 0, position: 0)
        g.take(elapsed: 0.1, position: 0.2)
        XCTAssertEqual(g.rate, 0.5, "one reading is not taken")
        g.take(elapsed: 0.2, position: 0.4)
        XCTAssertEqual(g.rate, 2, accuracy: 1e-9, "two that agree are")
        g.take(elapsed: 0.2, position: 0.4)  // paused
        g.take(elapsed: 0.3, position: 0.1)  // a loop's seam
        g.take(elapsed: 0.4, position: 9.0)  // a seek forward
        XCTAssertEqual(g.rate, 2, accuracy: 1e-9, "none of them moves it")
        g.take(elapsed: 0.5, position: 9.2)
        g.take(elapsed: 0.6, position: 9.4)
        XCTAssertEqual(g.rate, 2, accuracy: 1e-9)
        // A glide from 2 up: each report a little faster.
        var (t, x, r) = (0.6, 9.4, 2.0)
        for _ in 0..<30 {
            r *= 1.02
            t += 0.1
            x += r * 0.1
            g.take(elapsed: t, position: x)
        }
        XCTAssertEqual(g.rate, r, accuracy: r * 0.001, "the glide is followed")
        XCTAssertEqual(g.elapsed ?? 0, t, accuracy: 1e-9)
        g.take(elapsed: .nan, position: 1)
        g.take(elapsed: t + 0.1, position: nil)
        XCTAssertEqual(g.rate, r, accuracy: r * 0.001, "a report with no number or place changes nothing")
    }

    /// The rate as a field takes and shows it.
    func testARateIsTypedAndShownAsTheEngineHoldsIt() {
        XCTAssertEqual(PlaybackRate.typed("2"), 2)
        XCTAssertEqual(PlaybackRate.typed(" 1.25 "), 1.25)
        XCTAssertEqual(PlaybackRate.typed(".5"), 0.5)
        XCTAssertEqual(PlaybackRate.typed("0.01"), 0.03)
        XCTAssertEqual(PlaybackRate.typed("0.0001"), 0.03)
        XCTAssertEqual(PlaybackRate.typed("40"), 33)
        XCTAssertEqual(PlaybackRate.typed("1.23456"), 1.235)
        for bad in ["", "0", "0.0", "-1", "abc", "1e2", "inf", "nan", "1,5", ".", "1.2.3", "+2"] {
            XCTAssertNil(PlaybackRate.typed(bad), bad)
        }
        XCTAssertEqual(PlaybackRate.text(1), "1")
        XCTAssertEqual(PlaybackRate.text(0.5), "0.5")
        XCTAssertEqual(PlaybackRate.text(0.03), "0.03")
        XCTAssertEqual(PlaybackRate.text(33), "33")
        XCTAssertEqual(PlaybackRate.of(nil), 1)
        XCTAssertEqual(PlaybackRate.of(.string("x")), 1)
        XCTAssertEqual(PlaybackRate.of(.double(-2)), 1)
    }

    // MARK: When peaks are asked for

    /// Selecting Audio cues with another tab showing reads no file; showing the tab does.
    func testNoPeaksAreAskedWhileTheTabIsHidden() async {
        vc.setSelection([Self.intro])
        vc.tabView.selectTabViewItem(withIdentifier: "basics")
        vc.setSelection([TestSnapshots.fade])
        vc.setSelection([Self.intro])
        XCTAssertNil(panel.loading)
        XCTAssertEqual(waveformRequests, 0)
        vc.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        await panel.loading?.value
        // Showing the tab may lay the waveform out to a new width, which asks again for that width.
        XCTAssertGreaterThanOrEqual(waveformRequests, 1)
        await assertEventually("the peaks came") { self.wave.peaks != nil }
    }

    /// SM-01: in Show Mode no file is read for a waveform; back in Edit Mode it is.
    func testNoPeaksAreAskedInShowMode() async {
        vc.isLocked = true
        vc.setSelection([Self.intro])
        vc.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        XCTAssertNil(panel.loading)
        XCTAssertEqual(waveformRequests, 0)
        vc.isLocked = false
        await panel.loading?.value
        XCTAssertGreaterThanOrEqual(waveformRequests, 1)
    }

    /// While the window is being resized nothing is asked; once, when the resize ends.
    func testALiveResizeAsksForPeaksOnceWhenItEnds() {
        final class Resizing: WaveformView {
            var live = true
            override var inLiveResize: Bool { live }
        }
        let view = Resizing()
        var asked = 0
        view.onResize = { asked += 1 }
        for w in stride(from: 300, through: 600, by: 50) { view.setFrameSize(NSSize(width: w, height: 100)) }
        XCTAssertEqual(asked, 0)
        XCTAssertEqual(view.scale.width, 600, "the drawing follows meanwhile")
        view.live = false
        view.viewDidEndLiveResize()
        XCTAssertEqual(asked, 1)
        view.viewDidEndLiveResize()
        XCTAssertEqual(asked, 1, "owed once")
    }

    /// A start typed before the file's length is known is refused: nothing bounds it yet.
    func testAStartBeforeTheLengthIsKnownIsRefused() async {
        await showIntro()
        panel.show(cue: Self.intro, kind: rig.store.model?.cue(Self.intro)?.raw["kind"] ?? .null, duration: nil)
        type(panel.startField, "5")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.unknownLength"))
        XCTAssertEqual(panel.startField.stringValue, "00:00.000")
        XCTAssertTrue(kinds.isEmpty)
    }

    /// Zoomed in and scrolled to either end of the file while playing, each line just past a visible
    /// edge (a playhead, a slice marker, a trim: 0.15 s outside, so its x falls on the Start/End
    /// fields or the controls beside the waveform) is not drawn outside the waveform: with the one
    /// line set, every pixel outside the waveform renders as it does with no line.
    func testNoLineIsDrawnOutsideTheWaveformWhenZoomedScrolledAndPlaying() async throws {
        await showIntro()
        type(panel.startField, "20")
        await assertEventually { self.panel.startTime == 20 }
        type(panel.endField, "50")
        await assertEventually { self.panel.endTime == 50 }
        await answered()
        panel.showProgress(position: 23)  // playing
        let width = wave.bounds.width
        for _ in 0..<5 { pinch(0.5, at: windowPoint(atSeconds: 22)) }
        await peaksSettled()
        let host: NSView = vc.view
        let waveFrame = { host.convert(self.wave.bounds, from: self.wave) }
        let duration = try XCTUnwrap(wave.duration)
        // The lines as the panel set them, put back after each case.
        let (start, end, marks, head) = (wave.trimStart, wave.trimEnd, wave.sliceMarks, wave.playhead)
        func baseline() { (wave.trimStart, wave.trimEnd, wave.sliceMarks, wave.playhead) = (0, duration, [], nil) }
        defer { (wave.trimStart, wave.trimEnd, wave.sliceMarks, wave.playhead) = (start, end, marks, head) }

        /// Pixels outside the waveform that differ between two renders of the whole inspector.
        func stray(_ a: NSBitmapImageRep, _ b: NSBitmapImageRep) -> Int {
            let frame = waveFrame()
            let scale = CGFloat(a.pixelsWide) / host.bounds.width
            var count = 0
            for py in 0..<a.pixelsHigh {
                for px in 0..<a.pixelsWide {
                    let down = (CGFloat(py) + 0.5) / scale
                    let at = NSPoint(
                        x: (CGFloat(px) + 0.5) / scale, y: host.isFlipped ? down : host.bounds.height - down)
                    if frame.contains(at) { continue }
                    if a.colorAt(x: px, y: py) != b.colorAt(x: px, y: py) { count += 1 }
                }
            }
            return count
        }

        for direction: CGFloat in [-1, 1] {
            scroll(dx: direction * 100 * width, precise: true, at: windowPoint(atSeconds: panel.visible.start + 1))
            await peaksSettled()
            let (lo, hi) = panel.visible
            let sides: [(String, Double)] = [("left", lo - 0.15), ("right", hi + 0.15)]
            baseline()
            let empty = try renderView(host)
            for (side, t) in sides where t >= 0 && t <= duration {
                let cases: [(String, () -> Void)] = [
                    ("playhead", { self.wave.playhead = t }),
                    ("slice marker", { self.wave.sliceMarks = [t] }),
                    ("start trim", { self.wave.trimStart = t }),
                    ("end trim", { self.wave.trimEnd = t }),
                ]
                for (name, apply) in cases {
                    baseline()
                    apply()
                    // The line's x falls between the waveform and the edge of what is rendered.
                    let x = host.convert(NSPoint(x: wave.scale.x(t), y: 0), from: wave).x
                    XCTAssertTrue(
                        x >= 0 && x <= host.bounds.width
                            && !waveFrame().insetBy(dx: -0.5, dy: 0).contains(NSPoint(x: x, y: waveFrame().midY)),
                        "the \(name) \(side) of the view is drawn off the rendered area at x \(x)")
                    XCTAssertEqual(
                        stray(try renderView(host), empty), 0,
                        "the \(name) \(side) of the visible span, scrolled \(direction), is drawn outside the waveform")
                }
            }
        }
    }

    /// With slices (the left column then also carries a note), its Start, End, play count and Loop
    /// all sit inside the inspector, under the tab strip, level with the waveform.
    func testTheLeftColumnSitsInsideTheInspector() async throws {
        await showIntro()
        await addSlice(at: 30, expect: 1)
        XCTAssertFalse(panel.slicesNote.isHidden)
        window.setContentSize(NSSize(width: 900, height: 190))  // a short inspector
        vc.view.layoutSubtreeIfNeeded()
        let controls: [(String, NSView)] = [
            ("Start", panel.startField), ("End", panel.endField), ("Play count", panel.countField),
            ("Loop", panel.loopRadio),
        ]
        for (name, control) in controls {
            let frame = control.convert(control.bounds, to: vc.view)
            XCTAssertTrue(vc.view.bounds.contains(frame), "\(name) at \(frame) is outside \(vc.view.bounds)")
        }
        let top = panel.startField.convert(panel.startField.bounds, to: vc.view).maxY
        let waveTop = wave.convert(wave.bounds, to: vc.view).maxY
        XCTAssertEqual(top, waveTop, accuracy: 12, "Start is level with the top of the waveform")
        // One place for the column, not several the layout may pick between: with more than one, Start
        // was now and then laid out above the inspector after a resize. With the note, and without it.
        let column = try XCTUnwrap(panel.startField.superview?.superview)
        XCTAssertFalse(column.hasAmbiguousLayout, "the left column has one layout with the slices note")
        panel.deleteSlicesButton.performClick(nil)
        await assertEventually { self.panel.slicesNote.isHidden }
        vc.view.layoutSubtreeIfNeeded()
        XCTAssertFalse(column.hasAmbiguousLayout, "the left column has one layout without the note")
        let frame = panel.startField.convert(panel.startField.bounds, to: vc.view)
        XCTAssertTrue(vc.view.bounds.contains(frame), "Start at \(frame) is inside \(vc.view.bounds)")
    }

    /// With the view at the file's start and end the two trim handles sit on the waveform's edges
    /// and are drawn whole there: the outermost pixel columns hold the orange line, not half of it.
    func testTrimHandlesAtTheEdgesAreDrawnWhole() async throws {
        await showIntro()
        XCTAssertEqual(panel.startTime, 0)
        XCTAssertEqual(wave.scale.x(wave.endTime), wave.bounds.width, accuracy: 0.5)
        let rep = try renderView(wave)
        let y = Int((WaveformView.rulerHeight + 60) * CGFloat(rep.pixelsHigh) / wave.bounds.height)
        for px in [0, 1, rep.pixelsWide - 2, rep.pixelsWide - 1] {
            let c = try XCTUnwrap(rep.colorAt(x: px, y: y)?.usingColorSpace(.sRGB))
            XCTAssertGreaterThan(c.redComponent - c.blueComponent, 0.5, "pixel column \(px) of the edge handle")
        }
    }

    /// Slice 1 (0 to 10 s) of the 62.5 s file plays three times, then the rest once; the cue is
    /// started on the real engine.
    private func startLoopingSlice(count: Int = 3) async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        panel.editSliceCount(0)
        type(panel.sliceCountField, count == 0 ? "\u{221E}" : String(count))
        await assertEventually { self.panel.sliceMarks.first?.playCount == SlicePlay(integerLiteral: count) }
        await answered()
        // The click that placed the marker loaded the cue there: a click at the start loads it from
        // the beginning again.
        wave.click(atX: wave.scale.x(0))
        await assertEventually("the load at the start went out first") {
            self.rig.wire.sent.contains {
                if case .transport(_, .seek(_, 0)) = $0 { return true } else { return false }
            }
        }
        _ = await rig.store.transport(.start(cue: Self.intro))
    }

    /// Plays on `seconds` and returns where the line is drawn (a position in the file).
    private func playhead(after seconds: Double) async throws -> Double? {
        try await rig.advance(seconds)
        await assertEventually("progress shown") { self.rig.store.progress[Self.intro] != nil }
        return wave.playhead
    }

    /// A sliced cue with a looping slice, played past the end of that slice: the playhead returns
    /// to the slice's start each pass and stays within it, as the engine reports the file position.
    func testALoopingSlicesPlayheadReturnsToItsStartEachPass() async throws {
        await startLoopingSlice()
        var seen: [Double] = []
        for _ in 0..<27 {
            guard let p = try await playhead(after: 1) else { return XCTFail("no playhead while playing") }
            seen.append(p)
            XCTAssertLessThanOrEqual(p, 10.2, "stays within the slice while it loops: \(seen)")
        }
        let wraps = zip(seen, seen.dropFirst()).filter { $1 < $0 }.count
        XCTAssertEqual(wraps, 2, "returned to the slice start on each new pass: \(seen)")
        let later = try await playhead(after: 5)
        XCTAssertEqual(later ?? 0, 10 + 2, accuracy: 1.0, "on into the rest of the file")
    }

    /// A cue stopped draws no playhead line.
    func testAStoppedCueDrawsNoPlayhead() async throws {
        await startLoopingSlice()
        let playing = try await playhead(after: 4)
        XCTAssertNotNil(playing)
        _ = await rig.store.transport(.hardStop(cue: Self.intro))
        try await rig.advance(1)
        await assertEventually("progress ended") { self.rig.store.progress[Self.intro] == nil }
        XCTAssertNil(wave.playhead, "the line is gone once the cue stopped")
    }

    /// Esc (the engine's panic) while a slice loops: the cue fades out, and once the fade has
    /// ended the Time & Loops waveform draws no playhead line.
    func testAfterEscTheWaveformDrawsNoPlayhead() async throws {
        await startLoopingSlice()
        let playing = try await playhead(after: 4)
        XCTAssertNotNil(playing)
        _ = await rig.store.transport(.panic)
        try await rig.advance(0.1)
        try await rig.advance(10)
        await assertEventually("progress ended") { self.rig.store.progress[Self.intro] == nil }
        XCTAssertNil(wave.playhead, "no line once the panic fade is over")
    }

    /// Devamped while looping slice 1: the playhead has stayed within that slice, then moves on past
    /// its end into the next slice and keeps rising.
    func testDevampingMovesThePlayheadToTheNextSlice() async throws {
        await startLoopingSlice(count: 0)
        let devampID: ModelID = "00000000-0000-0000-0000-0000000000d1"
        var devamp = try XCTUnwrap(NewCueKind.devamp.cueJSON(id: devampID, patch: nil))
        var kind = try XCTUnwrap(devamp["kind"])
        kind.set("target", .string(Self.intro.raw))
        kind.set("devamp_mode", .string("current_slice"))
        devamp.set("kind", kind)
        let added = await rig.store.send(
            command: .addCue(devamp, list: TestSnapshots.mainList, parent: nil, index: 1))
        guard case .success = added else { return XCTFail("\(added)") }
        for _ in 0..<12 {
            let p = try await playhead(after: 1)
            XCTAssertLessThanOrEqual(p ?? 99, 10.2, "looping inside slice 1 before the devamp")
        }
        _ = await rig.store.transport(.start(cue: devampID))
        var seen: [Double] = []
        for _ in 0..<12 {
            if let p = try await playhead(after: 1) { seen.append(p) }
        }
        XCTAssertGreaterThan(seen.last ?? 0, 10.5, "moved on past slice 1: \(seen)")
        let moved = try XCTUnwrap(seen.firstIndex { $0 > 10.2 })
        let rest = Array(seen[moved...])
        XCTAssertEqual(rest, rest.sorted(), "rises once it has moved on: \(seen)")
    }

    /// The line is drawn where the engine says it is.
    func testThePlayheadIsDrawnAtTheReportedPosition() async {
        await showIntro()
        panel.showProgress(position: 13)
        XCTAssertEqual(wave.playhead, 13)
        panel.showProgress(position: nil)
        XCTAssertNil(wave.playhead)
    }

    // MARK: Slices

    private func slices(_ k: JSONValue?) -> [[Double]] {
        (k?["slices"]?.arrayValue ?? []).map { [$0["time"]?.doubleValue ?? -1, $0["play_count"]?.doubleValue ?? -1] }
    }

    private var modelKind: JSONValue? { rig.store.model?.cue(Self.intro)?.raw["kind"] }

    /// Every edit sent from the tab has been answered (the engine has it).
    private func answered() async { await assertEventually("answered") { self.vc.pendingKinds.isEmpty } }

    /// Clicks at `t` and adds a slice there; waits until the model has `count` markers.
    private func addSlice(at t: Double, expect count: Int) async {
        wave.click(atX: wave.scale.x(t))
        XCTAssertTrue(panel.addSliceButton.isEnabled)
        fire(panel.addSliceButton)
        await assertEventually("\(count) markers") { self.panel.sliceMarks.count == count }
        await answered()
    }

    /// W5/W6: the new-slice button is plural while a section is selected; the remove-all button says Delete.
    func testSliceButtonTitlesFollowTheSelection() async {
        await showIntro()
        XCTAssertEqual(panel.addSliceButton.title, loc("timeLoops.addSlice"))
        XCTAssertTrue(loc("timeLoops.deleteSlices").hasPrefix("Delete"), panel.deleteSlicesButton.title)
        XCTAssertEqual(panel.deleteSlicesButton.title, loc("timeLoops.deleteSlices"))
        wave.beginPress(atX: wave.scale.x(5))
        wave.endPress(atX: wave.scale.x(15))
        XCTAssertNotNil(wave.selection)
        XCTAssertEqual(panel.addSliceButton.title, loc("timeLoops.addSlices"))
        XCTAssertNotEqual(loc("timeLoops.addSlices"), loc("timeLoops.addSlice"))
        wave.click(atX: wave.scale.x(10))
        XCTAssertEqual(panel.addSliceButton.title, loc("timeLoops.addSlice"), "a click clears the section")
    }

    /// A section selected in the waveform, then Delete (all slices): the slices go and the selection with
    /// them (QLab's Delete All).
    func testDeletingAllSlicesClearsTheSelection() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        await addSlice(at: 20, expect: 2)
        wave.beginPress(atX: wave.scale.x(5))
        wave.endPress(atX: wave.scale.x(15))
        XCTAssertNotNil(wave.selection)
        XCTAssertTrue(panel.deleteSlicesButton.isEnabled)
        fire(panel.deleteSlicesButton)
        await assertEventually("the slices are gone") { self.panel.sliceMarks.isEmpty }
        XCTAssertNil(wave.selection, "the selection goes with them")
        XCTAssertEqual(panel.addSliceButton.title, loc("timeLoops.addSlice"), "no section to add slices in")
    }

    /// AUD-12: a click places the insertion point and the new-slice button puts a marker there,
    /// in time order; the slice before a new marker plays once and the one after keeps its count.
    /// A marker too near a trim or another marker is refused.
    func testAddingSlicesAtTheInsertionPoint() async {
        await showIntro()
        XCTAssertFalse(panel.addSliceButton.isEnabled, "nowhere to add yet")
        XCTAssertFalse(panel.deleteSlicesButton.isEnabled)
        XCTAssertTrue(panel.slicesNote.isHidden)
        await addSlice(at: 10, expect: 1)
        XCTAssertEqual(slices(kinds.last), [[10, 1]])
        panel.editSliceCount(0)
        type(panel.sliceCountField, "3")
        await assertEventually { self.panel.sliceMarks.first?.playCount == 3 }
        await answered()
        await addSlice(at: 5, expect: 2)
        XCTAssertEqual(slices(kinds.last), [[5, 1], [10, 3]], "the split slice's count stays after the marker")
        XCTAssertFalse(panel.slicesNote.isHidden, "the note says each slice has its own count")
        XCTAssertFalse(panel.loopRadio.isEnabled)
        XCTAssertEqual(wave.sliceMarks, [5, 10])
        XCTAssertEqual(wave.sliceCounts, [1, 3, 1])
        let sent = kinds.count
        wave.click(atX: wave.scale.x(5.02))
        fire(panel.addSliceButton)
        XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.slice"))
        wave.click(atX: wave.scale.x(0))
        fire(panel.addSliceButton)
        XCTAssertEqual(kinds.count, sent, "nothing sent for a refused marker")
    }

    /// AUD-14: a marker dragged sends its new time once, kept 0.05 s from its neighbours; dragged
    /// out of the waveform and let go it is deleted, but brought back in first it is only moved.
    func testDraggingSliceMarkersMovesAndDeletesThem() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        await addSlice(at: 20, expect: 2)
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(20)))
        XCTAssertEqual(wave.dragging, .slice(1))
        wave.drag(toX: wave.scale.x(4))
        XCTAssertEqual(wave.sliceMarks[1], 10.05, accuracy: 1e-9, "stops 0.05 s after the marker before")
        XCTAssertEqual(kinds.count, 2, "nothing is sent mid-drag")
        wave.drag(toX: wave.scale.x(30))
        wave.endDrag()
        await assertEventually { self.slices(self.kinds.last) == [[10, 1], [30, 1]] }
        await assertEventually { self.wave.sliceMarks == [10, 30] }
        // Out of the view and back in: a move.
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(10)))
        wave.drag(toX: wave.scale.x(12), y: -40)
        XCTAssertTrue(wave.removing)
        wave.drag(toX: wave.scale.x(12), y: 40)
        XCTAssertFalse(wave.removing)
        wave.endDrag()
        await assertEventually { self.slices(self.kinds.last) == [[12, 1], [30, 1]] }
        await assertEventually { self.wave.sliceMarks == [12, 30] }
        // Out of the view and let go: gone.
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(30)))
        wave.drag(toX: wave.scale.x(31), y: -40)
        wave.endDrag()
        await assertEventually { self.slices(self.kinds.last) == [[12, 1]] }
    }

    /// Slice edits made one after another before the engine answers each keep the earlier ones.
    func testQuickSliceEditsBuildOnEachOther() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        await addSlice(at: 20, expect: 2)
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(10)))
        wave.drag(toX: wave.scale.x(12))
        wave.endDrag()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(20)))
        wave.drag(toX: wave.scale.x(40))
        wave.endDrag()
        panel.editSliceCount(1)
        type(panel.sliceCountField, "5")
        await assertEventually { self.slices(self.kinds.last) == [[12, 1], [40, 5]] }
        await assertEventually { self.slices(self.modelKind) == [[12, 1], [40, 5]] }
    }

    /// Another client (or OSC, or an undo) adds a marker at `t` while the tab has the cue shown.
    private func addMarkerElsewhere(_ t: Double) async {
        guard var k = modelKind else { return XCTFail("no kind") }
        let marks = (k["slices"]?.arrayValue ?? []) + [.object(["time": .double(t), "play_count": .int(1)])]
        k.set("slices", .array(marks.sorted { ($0["time"]?.doubleValue ?? 0) < ($1["time"]?.doubleValue ?? 0) }))
        _ = await rig.store.send(command: .setProperty(Self.intro, .kind(k)), coalesce: nil)
        await assertEventually("the tab has the other edit") { self.panel.sliceMarks.contains { $0.time == t } }
        await answered()
    }

    /// A marker added elsewhere while a marker is dragged is kept when the drag is let go: the
    /// drag sends only its own move.
    func testAnEditElsewhereDuringADragIsKept() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        await addSlice(at: 20, expect: 2)
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(10)))
        wave.drag(toX: wave.scale.x(12))
        await addMarkerElsewhere(40)
        XCTAssertEqual(wave.sliceMarks, [12, 20], "the drag keeps its own view meanwhile")
        wave.endDrag()
        await assertEventually { self.slices(self.modelKind) == [[12, 1], [20, 1], [40, 1]] }
        XCTAssertEqual(slices(kinds.last), [[12, 1], [20, 1], [40, 1]])
        XCTAssertEqual(wave.sliceMarks, [12, 20, 40])
    }

    /// A drag let go where it began leaves no stale view behind: a new slice added next keeps a
    /// marker added elsewhere during the drag.
    func testANewSliceAfterAnUnchangedDragKeepsAnEditElsewhere() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(10)))
        await addMarkerElsewhere(40)
        wave.endDrag()
        XCTAssertEqual(wave.sliceMarks, [10, 40])
        await addSlice(at: 30, expect: 3)
        XCTAssertEqual(slices(kinds.last), [[10, 1], [30, 1], [40, 1]])
    }

    /// Each slice change applies to the cue it is given, touching only its own marker; a marker
    /// that is gone or a place too near another changes nothing.
    func testSliceChangesApplyToTheCurrentKind() {
        let base = TimeLoopsPanel.apply(
            .addSlice(20), to: TimeLoopsPanel.apply(.addSlice(10), to: TestSnapshots.audioKind("a.wav")))
        XCTAssertEqual(slices(base), [[10, 1], [20, 1]])
        XCTAssertEqual(slices(TimeLoopsPanel.apply(.moveSlice(from: 10, to: 12), to: base)), [[12, 1], [20, 1]])
        XCTAssertEqual(TimeLoopsPanel.apply(.moveSlice(from: 11, to: 12), to: base), base, "no marker there")
        XCTAssertEqual(TimeLoopsPanel.apply(.moveSlice(from: 10, to: 25), to: base), base, "never past a neighbour")
        XCTAssertEqual(TimeLoopsPanel.apply(.addSlice(20.01), to: base), base, "too near")
        XCTAssertEqual(slices(TimeLoopsPanel.apply(.removeSlice(10), to: base)), [[20, 1]])
        XCTAssertEqual(slices(TimeLoopsPanel.apply(.sliceCount(20, 0), to: base)), [[10, 1], [20, 0]])
        XCTAssertEqual(TimeLoopsPanel.apply(.sliceCount(30, 2), to: base), base)
        // A skipped slice and one looping until devamped are written apart and read back apart.
        let skipped = TimeLoopsPanel.apply(
            .playCount(.endless), to: TimeLoopsPanel.apply(.sliceCount(10, .skip), to: base))
        XCTAssertEqual(skipped["slices"]?.arrayValue?.map { $0["play_count"] }, [.string("skip"), .int(1)])
        XCTAssertEqual(skipped["last_slice_play_count"], .int(0))
        XCTAssertEqual(TimeLoopsPanel.marks(of: skipped).map(\.playCount), [.skip, .times(1)])
        XCTAssertEqual(SlicePlay(json: skipped["last_slice_play_count"]), .endless)
        for bad in [JSONValue.string("loop"), .int(-1), .double(1.5), .null, .bool(true)] {
            XCTAssertNil(SlicePlay(json: bad), "\(bad)")
        }
        XCTAssertEqual(
            ["3", "0", "x", "\u{221E}"].map(SlicePlay.init(typed:)), [.times(3), .skip, .endless, .endless])
        let faded = TimeLoopsPanel.apply(.fades(fadeIn: 2, fadeOut: nil, curve: "s_curve"), to: base)
        XCTAssertEqual(faded["fade_in"]?["duration"]?.doubleValue, 2)
        XCTAssertEqual(faded["fade_out"]?["duration"]?.doubleValue, 0, "the fade-out is kept")
        XCTAssertEqual(faded["fade_out"]?["curve"], .string("s_curve"))
    }

    /// AUD-12: clearing removes every marker; it is off while there are none.
    func testClearingSlices() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        await addSlice(at: 20, expect: 2)
        XCTAssertTrue(panel.deleteSlicesButton.isEnabled)
        fire(panel.deleteSlicesButton)
        await assertEventually { !self.panel.hasSlices }
        await answered()
        XCTAssertEqual(slices(kinds.last), [])
        XCTAssertFalse(panel.deleteSlicesButton.isEnabled)
        XCTAssertTrue(panel.slicesNote.isHidden)
        XCTAssertTrue(panel.loopRadio.isEnabled)
    }

    /// AUD-12: a double-click on a slice's count edits it in place: a number of plays, a letter
    /// to loop until devamped (the last slice's count is the cue's), and 0 is refused.
    func testEditingEachSlicesPlayCount() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        let first = wave.countRect(0)
        wave.doubleClick(atX: first.midX, y: first.midY)
        XCTAssertEqual(panel.editingSlice, 0)
        XCTAssertFalse(panel.sliceCountField.isHidden)
        XCTAssertEqual(panel.sliceCountField.stringValue, "1")
        type(panel.sliceCountField, "4")
        await assertEventually { self.slices(self.kinds.last) == [[10, 4]] }
        XCTAssertTrue(panel.sliceCountField.isHidden)
        let last = wave.countRect(1)
        wave.doubleClick(atX: last.midX, y: last.midY)
        XCTAssertEqual(panel.editingSlice, 1, "the slice after the last marker")
        type(panel.sliceCountField, "loop")
        await assertEventually { normalised(self.kinds.last?["last_slice_play_count"]) == .double(0) }
        await assertEventually { self.wave.sliceCounts == [4, 0] }
        panel.editSliceCount(1)
        XCTAssertEqual(panel.sliceCountField.stringValue, "\u{221E}")
        // 0 skips the slice: stored apart from the loop's 0, and offered back as 0.
        panel.editSliceCount(0)
        type(panel.sliceCountField, "0")
        await assertEventually { self.kinds.last?["slices"]?.arrayValue?.first?["play_count"] == .string("skip") }
        await assertEventually { self.wave.sliceCounts == [.skip, .endless] }
        panel.editSliceCount(0)
        XCTAssertEqual(panel.sliceCountField.stringValue, "0")
        await answered()
        let sent = kinds.count
        for bad in ["-1", "1.5", "1000001", "?", ""] {
            panel.editSliceCount(0)
            vc.messageLabel.stringValue = ""
            type(panel.sliceCountField, bad)
            XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.sliceCount"), bad)
        }
        XCTAssertEqual(kinds.count, sent, "a value that is no count changes nothing")
        wave.doubleClick(atX: wave.scale.x(5), y: wave.waveRect.midY)
        XCTAssertNil(panel.editingSlice, "only on the counts along the bottom")
    }

    /// The trims stop 0.05 s short of the slice markers, dragged or typed: core would drop a
    /// marker they passed.
    func testTrimsStopShortOfSliceMarkers() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        type(panel.endField, "10.01")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.trimSlices"))
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(62.5)))
        wave.drag(toX: wave.scale.x(0))
        XCTAssertEqual(wave.trimEnd ?? 0, 10.05, accuracy: 1e-9)
        wave.endDrag()
        await assertEventually { normalised(self.kinds.last?["end_time"]) == .double(10.05) }
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0)))
        wave.drag(toX: wave.scale.x(20))
        XCTAssertEqual(wave.trimStart, 9.95, accuracy: 1e-9)
        wave.endDrag()
        await assertEventually { normalised(self.kinds.last?["start_time"]) == .double(9.95) }
        type(panel.startField, "9.99")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.trimSlices"))
        XCTAssertEqual(slices(modelKind), [[10, 1]], "the marker is kept")
    }

    // MARK: Built-in fades

    /// AUD-10: switching the built-in fades on gives each way a fade of 1 s (a quarter of a short
    /// cue at most); the curve menu offers Linear and Custom and the lock, and a standard curve an older
    /// show holds; off sets both lengths to 0.
    func testTheFadeSwitchAndCurve() async {
        await showIntro()
        XCTAssertEqual(panel.fadeCheck.state, .off)
        XCTAssertFalse(panel.fadeCurvePopup.isEnabled)
        XCTAssertFalse(wave.fadesShown)
        panel.fadeCheck.state = .on
        fire(panel.fadeCheck)
        await assertEventually { self.panel.hasFades }
        await answered()
        XCTAssertEqual(kinds.last?["fade_in"], .object(["duration": .double(1), "curve": .string("linear")]))
        XCTAssertEqual(kinds.last?["fade_out"], .object(["duration": .double(1), "curve": .string("linear")]))
        XCTAssertTrue(wave.fadesShown)
        XCTAssertTrue(panel.fadeCurvePopup.isEnabled)
        // QLab's menu: a linear and a custom shape, and the lock.
        let shapes = [loc("fade.curve.linear"), loc("fade.shape.custom")]
        XCTAssertEqual(panel.fadeCurvePopup.itemTitles, shapes + ["", loc("timeLoops.fadeLock")])
        // A show saved with another standard curve keeps it, shown as a third item until a shape is picked.
        vc.sendTimeLoops(.fades(fadeIn: nil, fadeOut: nil, curve: "equal_power"))
        await assertEventually { self.panel.fadeCurve == "equal_power" }
        await answered()
        XCTAssertEqual(kinds.last?["fade_out"]?["curve"], .string("equal_power"))
        XCTAssertEqual(wave.fadeCurve, "equal_power")
        XCTAssertEqual(
            panel.fadeCurvePopup.itemTitles, shapes + [loc("fade.curve.equal_power"), "", loc("timeLoops.fadeLock")])
        XCTAssertEqual(panel.fadeCurvePopup.indexOfSelectedItem, 2)
        panel.fadeCurvePopup.selectItem(at: 0)
        fire(panel.fadeCurvePopup)
        await assertEventually { self.panel.fadeCurve == "linear" }
        await answered()
        XCTAssertEqual(kinds.last?["fade_out"]?["curve"], .string("linear"))
        XCTAssertNil(kinds.last?["fade_shape"], "Linear on a cue with no shape of its own makes none")
        XCTAssertEqual(panel.fadeCurvePopup.itemTitles, shapes + ["", loc("timeLoops.fadeLock")])
        panel.fadeCheck.state = .off
        fire(panel.fadeCheck)
        await assertEventually { !self.panel.hasFades }
        await answered()
        XCTAssertEqual(kinds.last?["fade_in"], .object(["duration": .double(0), "curve": .string("linear")]))
        XCTAssertEqual(kinds.last?["fade_out"]?["duration"], .double(0))
        XCTAssertFalse(wave.fadesShown)
        // A short cue gets a quarter of its length each way.
        type(panel.endField, "2")
        await assertEventually { self.panel.endTime == 2 }
        await answered()
        panel.fadeCheck.state = .on
        fire(panel.fadeCheck)
        await assertEventually { self.panel.hasFades }
        await answered()
        XCTAssertEqual(kinds.last?["fade_in"]?["duration"], .double(0.5))
    }

    /// AUD-14: the fade handles along the top of the waves drag the fade-in and fade-out lengths,
    /// sent once when let go; neither passes the other.
    func testDraggingTheFadeHandles() async {
        await showIntro()
        panel.fadeCheck.state = .on
        fire(panel.fadeCheck)
        await assertEventually { self.panel.hasFades }
        await answered()
        let top = wave.waveRect.minY + 2
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(1), y: top))
        XCTAssertEqual(wave.dragging, .fadeIn)
        wave.drag(toX: wave.scale.x(3), y: top)
        let sent = kinds.count
        wave.endDrag()
        await assertEventually { self.kinds.count == sent + 1 }
        XCTAssertEqual(kinds.last?["fade_in"]?["duration"], .double(3))
        XCTAssertEqual(kinds.last?["fade_out"]?["duration"], .double(1))
        await assertEventually { self.panel.fadeIn == 3 }
        await answered()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(61.5), y: top))
        XCTAssertEqual(wave.dragging, .fadeOut)
        wave.drag(toX: wave.scale.x(0), y: top)
        XCTAssertEqual(wave.fadeOut, 59.5, accuracy: 1e-9, "stops where the fade-in ends")
        wave.endDrag()
        await assertEventually { self.panel.fadeOut == 59.5 }
        await answered()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0), y: 2), "in the ruler the start trim is taken")
        XCTAssertEqual(wave.dragging, .start)
        wave.endDrag()
    }

    /// A curve chosen right after a fade drag, before the engine answers, keeps the drag.
    func testQuickFadeEditsBuildOnEachOther() async {
        await showIntro()
        panel.fadeCheck.state = .on
        fire(panel.fadeCheck)
        let top = wave.waveRect.minY + 2
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(1), y: top))
        wave.drag(toX: wave.scale.x(2), y: top)
        wave.endDrag()
        vc.sendTimeLoops(.fades(fadeIn: nil, fadeOut: nil, curve: "s_curve"))
        let want: JSONValue = .object(["duration": .double(2), "curve": .string("s_curve")])
        await assertEventually { self.kinds.last?["fade_in"] == want }
        await assertEventually { normalised(self.modelKind?["fade_in"]) == want }
    }

    // MARK: Built-in fade shape (QLab 5 manual p. 180)

    /// The shape reads and writes `kind.fade_shape` as the engine's fixture holds it; none is nil, and
    /// a kind the built-in fades do not take reads as linear.
    func testTheBuiltInFadeShapeReadsAndWritesTheEnginesForm() throws {
        let command = try Fixtures.json("client", "command_set_built_in_fade_shape")
        let stored = try XCTUnwrap(command["command"]?["property"]?["value"]?["fade_shape"])
        let shape = try XCTUnwrap(BuiltInFadeShape(json: stored))
        XCTAssertEqual(shape.rising.points, [FadeCurveSpec.Point(t: 0.4, v: 0.8)])
        XCTAssertEqual(shape.kind, .linear)
        XCTAssertTrue(shape.lock)
        XCTAssertEqual(normalised(shape.json), normalised(stored))
        XCTAssertNil(BuiltInFadeShape(json: .null))
        XCTAssertNil(BuiltInFadeShape(json: nil))
        var odd = stored
        odd.set("rising", .object(["type": .string("s_curve"), "parameter": .double(1), "points": .array([])]))
        odd.set("lock", .bool(false))
        XCTAssertEqual(BuiltInFadeShape(json: odd)?.rising.kind, .linear)
        XCTAssertEqual(BuiltInFadeShape(json: odd)?.lock, false)
        // A point edit on a cue with none gives it a straight, locked shape; the other fade untouched.
        let kind = TimeLoopsPanel.apply(
            .fadePoints(rising: false, points: [.init(t: 0.5, v: 0.3)], gesture: nil),
            to: .object(["fade_shape": .null]))
        let made = try XCTUnwrap(BuiltInFadeShape(json: kind["fade_shape"]))
        XCTAssertEqual(made.falling.points, [.init(t: 0.5, v: 0.3)])
        XCTAssertEqual(made.rising.points, [])
        XCTAssertEqual(made.kind, .linear)
        XCTAssertTrue(made.lock)
    }

    /// The point rules both editors share: an added point keeps off the ends and its neighbours,
    /// a 65th is refused, a move stays between its neighbours.
    func testFadePointsKeepTheirOrderAndLimit() {
        let two = [FadeCurveSpec.Point(t: 0.3, v: 0.2), .init(t: 0.6, v: 0.9)]
        XCTAssertEqual(FadeCurveSpec.adding(.init(t: 0.5, v: 1.4), to: two)?.index, 1)
        XCTAssertEqual(FadeCurveSpec.adding(.init(t: 0.5, v: 1.4), to: two)?.points[1].v, 1, "held to the graph")
        XCTAssertEqual(FadeCurveSpec.adding(.init(t: 0, v: 0), to: two)?.points[0].t, FadeCurveSpec.pointGap)
        XCTAssertNil(FadeCurveSpec.adding(.init(t: 0.3005, v: 0), to: two), "too near another")
        let full = (1...FadeCurveSpec.maxPoints).map { FadeCurveSpec.Point(t: Double($0) / 100, v: 0.5) }
        XCTAssertNil(FadeCurveSpec.adding(.init(t: 0.9, v: 0), to: full))
        XCTAssertEqual(
            FadeCurveSpec.moving(0, to: .init(t: 0.9, v: 0.5), in: two)?[0].t ?? 0, 0.6 - FadeCurveSpec.pointGap,
            accuracy: 1e-12)
        XCTAssertNil(FadeCurveSpec.moving(2, to: .init(t: 0.9, v: 0.5), in: two))
        XCTAssertNil(FadeCurveSpec.moving(0, to: two[0], in: two), "not moved")
    }

    /// The built-in fades on, 20 s each way (the fade in 200 points wide at 10 points a second).
    private func longFades() async {
        panel.fadeCheck.state = .on
        fire(panel.fadeCheck)
        await assertEventually { self.panel.hasFades }
        await answered()
        vc.sendTimeLoops(.fades(fadeIn: 20, fadeOut: 20, curve: nil))
        await assertEventually { self.panel.fadeIn == 20 && self.panel.fadeOut == 20 }
        await answered()
    }

    /// Where the fade in's line is drawn `f` of the way through it.
    private func onFadeIn(_ f: Double) -> NSPoint {
        wave.fadeLocation(FadeCurveSpec.Point(t: f, v: wave.fadeValue(rising: true, at: f)), rising: true)
    }

    /// Picks the shape menu's item with `tag` as a click on it does.
    private func pickFadeMenu(_ item: TimeLoopsPanel.FadeMenuItem) {
        panel.fadeCurvePopup.selectItem(withTag: item.rawValue)
        fire(panel.fadeCurvePopup)
    }

    /// A drag of the mouse to `point` (the waveform's coordinates), as AppKit delivers it.
    private func mouseDragged(to point: NSPoint) {
        let event = NSEvent.mouseEvent(
            with: .leftMouseDragged, location: wave.convert(point, to: nil), modifierFlags: [], timestamp: 0,
            windowNumber: wave.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
        wave.mouseDragged(with: event)
    }

    /// The fade in's points in the model.
    private var modelRisingPoints: [FadeCurveSpec.Point]? {
        BuiltInFadeShape(json: modelKind?["fade_shape"])?.rising.points
    }

    /// Flow: built-in fades on, linear shape; a drag on the fade line adds a point and the fade
    /// follows the drag with straight segments (the shape stays linear); with the custom shape the
    /// same drag gives a smooth curve; each drag is one undo step.
    func testDraggingOnTheFadeLineAddsAPointFollowedWithStraightLinesOrASmoothCurveInOneUndoStep() async {
        await showIntro()
        await longFades()
        XCTAssertNil(panel.fadeShape, "no shape of its own yet: the fades follow their linear curves")
        let press = onFadeIn(0.5)
        XCTAssertEqual(press.y, wave.fadeLocation(.init(t: 0.5, v: 0.5), rising: true).y, accuracy: 0.01)
        XCTAssertTrue(wave.beginDrag(atX: press.x, y: press.y), "a press on the fade line takes a point")
        XCTAssertEqual(wave.dragging, .fadePoint(rising: true, index: 0))
        // Straight up, as the hand raises a level: the pointer never leaves the press's x.
        let top = wave.fadeLocation(.init(t: 0.5, v: 0.9), rising: true)
        XCTAssertEqual(top.x, press.x, accuracy: 0.01)
        mouseDragged(to: NSPoint(x: top.x, y: (press.y + top.y) / 2))
        mouseDragged(to: top)
        wave.endDrag()
        await assertEventually { self.modelRisingPoints?.count == 1 }
        await answered()
        let shape = BuiltInFadeShape(json: modelKind?["fade_shape"])
        XCTAssertEqual(shape?.kind, .linear, "a drag does not make the shape custom")
        XCTAssertEqual(shape?.lock, true)
        XCTAssertEqual(shape?.rising.points.first?.t ?? 0, 0.5, accuracy: 0.01)
        XCTAssertEqual(shape?.rising.points.first?.v ?? 0, 0.9, accuracy: 0.01)
        XCTAssertEqual(shape?.falling.points, [], "the fade out is untouched")
        // Straight segments through the point: half way up to it at a quarter of the fade.
        XCTAssertEqual(wave.fadeShape, shape, "the waveform draws the model's shape")
        XCTAssertEqual(wave.fadeValue(rising: true, at: 0.25), 0.45, accuracy: 0.01)
        XCTAssertEqual(wave.fadeValue(rising: true, at: 0.5), 0.9, accuracy: 0.01)
        XCTAssertEqual(wave.fadeValue(rising: true, at: 0.75), 0.95, accuracy: 0.01)
        XCTAssertEqual(panel.fadeCurvePopup.selectedItem?.title, loc("fade.curve.linear"))
        // Every step of the drag went out under one coalesce key.
        let keys = Set(
            rig.wire.sent.compactMap { m -> String? in
                guard case .command(_, let c, let key) = m, (try? c.json.text())?.contains("fade_shape") == true
                else { return nil }
                return key
            })
        XCTAssertEqual(keys.count, 1, "\(keys)")
        await rig.store.undo()
        await assertEventually("one undo takes the whole drag back") { self.modelKind?["fade_shape"] == .null }
        await assertEventually { self.wave.fadeShape == nil }

        // The custom shape: the same drag gives a smooth curve near the point.
        pickFadeMenu(.custom)
        await assertEventually { self.panel.fadeShape?.kind == .custom }
        await answered()
        XCTAssertEqual(panel.fadeCurvePopup.selectedItem?.title, loc("fade.shape.custom"))
        let again = onFadeIn(0.5)
        XCTAssertTrue(wave.beginDrag(atX: again.x, y: again.y))
        wave.drag(toX: top.x, y: top.y)
        wave.endDrag()
        await assertEventually { self.modelRisingPoints?.count == 1 }
        await answered()
        let custom = BuiltInFadeShape(json: modelKind?["fade_shape"])
        XCTAssertEqual(custom?.kind, .custom)
        let smooth = FadeCurveSpec.drawn(custom!.rising, rising: true, at: 0.25)
        XCTAssertEqual(wave.fadeValue(rising: true, at: 0.25), smooth, accuracy: 1e-9)
        XCTAssertGreaterThan(abs(smooth - 0.45), 0.02, "not the straight line")
        XCTAssertLessThan(
            wave.fadeValue(rising: true, at: 0.5), 0.9, "a custom curve passes near its point, not through it")
        await rig.store.undo()
        await assertEventually("one undo takes the drag back, the custom shape stays") {
            self.modelRisingPoints == [] && BuiltInFadeShape(json: self.modelKind?["fade_shape"])?.kind == .custom
        }
    }

    /// A press on a fade's point chooses it and Delete removes it (one edit); a press on the waves
    /// away from the fade line still moves the cue; Show Mode takes no point.
    func testDeleteRemovesTheChosenFadePointAndAPressOffTheLineSeeks() async {
        await showIntro()
        await longFades()
        vc.sendTimeLoops(.fadePoints(rising: false, points: [.init(t: 0.5, v: 0.2)], gesture: nil))
        await assertEventually { BuiltInFadeShape(json: self.modelKind?["fade_shape"])?.falling.points.count == 1 }
        await answered()
        let at = wave.fadeLocation(.init(t: 0.5, v: 0.2), rising: false)
        XCTAssertTrue(wave.beginDrag(atX: at.x + 2, y: at.y - 2), "a press near the point takes it")
        XCTAssertEqual(wave.dragging, .fadePoint(rising: false, index: 0))
        wave.endDrag()
        XCTAssertEqual(wave.chosenFadePoint?.index, 0)
        let delete = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
            characters: "\u{7F}", charactersIgnoringModifiers: "\u{7F}", isARepeat: false, keyCode: 51)!
        XCTAssertTrue(wave.takesKey(delete), "Delete goes to the waveform before a cue hotkey")
        wave.keyDown(with: delete)
        await assertEventually { BuiltInFadeShape(json: self.modelKind?["fade_shape"])?.falling.points == [] }
        XCTAssertNil(wave.chosenFadePoint)
        XCTAssertFalse(wave.takesKey(delete), "with no point chosen Delete is not the waveform's")
        // Away from the line, inside the fade in: a press is a click on the waves.
        let off = wave.fadeLocation(.init(t: 0.5, v: 0.95), rising: true)
        XCTAssertFalse(wave.beginDrag(atX: off.x, y: off.y))
        // A full shape: a press on the line far from its points adds none, and is still not a
        // click that moves the cue.
        let full = (0..<FadeCurveSpec.maxPoints).map { FadeCurveSpec.Point(t: 0.01 + Double($0) * 0.004, v: 0.5) }
        vc.sendTimeLoops(.fadePoints(rising: true, points: full, gesture: nil))
        await assertEventually { BuiltInFadeShape(json: self.modelKind?["fade_shape"])?.rising.points.count == 64 }
        await answered()
        let past = onFadeIn(0.8)
        XCTAssertTrue(wave.beginDrag(atX: past.x, y: past.y), "the press is the fade line's, not a click")
        XCTAssertNil(wave.dragging)
        wave.endDrag()
        XCTAssertEqual(BuiltInFadeShape(json: modelKind?["fade_shape"])?.rising.points.count, 64)
        // Show Mode: the line takes no point, and the chosen point is forgotten.
        XCTAssertTrue(wave.beginDrag(atX: onFadeIn(0.01).x, y: onFadeIn(0.01).y))
        wave.endDrag()
        XCTAssertNotNil(wave.chosenFadePoint)
        panel.isLocked = true
        XCTAssertNil(wave.chosenFadePoint)
        let line = onFadeIn(0.5)
        XCTAssertFalse(wave.beginDrag(atX: line.x, y: line.y))
        panel.isLocked = false
    }

    /// Flow: the shape menu offers linear and custom, and the lock; with the lock on, moving the
    /// cue's start or end time moves the fades with it; off, they keep to the file's start and end.
    func testTheShapeMenuOffersLinearCustomAndTheLockAndTheLockedFadesMoveWithTheTrims() async {
        await showIntro()
        await longFades()
        XCTAssertEqual(
            panel.fadeCurvePopup.itemTitles,
            [loc("fade.curve.linear"), loc("fade.shape.custom"), "", loc("timeLoops.fadeLock")])
        let lockItem = panel.fadeCurvePopup.menu?.item(withTag: TimeLoopsPanel.FadeMenuItem.lock.rawValue)
        XCTAssertEqual(lockItem?.state, .on, "a cue with no shape of its own is locked")
        type(panel.startField, "5")
        type(panel.endField, "50")
        await assertEventually { self.panel.startTime == 5 && self.panel.endTime == 50 }
        await answered()
        XCTAssertEqual(wave.fadeInStart, 5)
        XCTAssertEqual(wave.fadeOutEnd, 50)
        XCTAssertEqual(wave.fadeLocation(.init(t: 0, v: 0), rising: true).x, wave.scale.x(5), accuracy: 0.01)
        XCTAssertEqual(wave.fadeLocation(.init(t: 1, v: 0), rising: false).x, wave.scale.x(50), accuracy: 0.01)

        pickFadeMenu(.lock)
        await assertEventually { self.panel.fadeShape?.lock == false }
        await answered()
        XCTAssertEqual(modelKind?["fade_shape"]?["lock"], .bool(false))
        XCTAssertEqual(lockItem?.state ?? .on, .off)
        XCTAssertEqual(panel.fadeCurvePopup.selectedItem?.title, loc("fade.curve.linear"), "the pop-up shows the shape")
        XCTAssertEqual(wave.fadeInStart, 0, "unlocked: the fade in starts with the file")
        XCTAssertEqual(wave.fadeOutEnd, 62.5, "and the fade out ends with it")
        type(panel.startField, "8")
        await assertEventually { self.panel.startTime == 8 }
        await answered()
        XCTAssertEqual(wave.fadeInStart, 0, "a trim moved does not move an unlocked fade")

        pickFadeMenu(.lock)
        await assertEventually { self.panel.fadeShape?.lock == true }
        await answered()
        XCTAssertEqual(panel.fadeCurvePopup.menu?.item(withTag: TimeLoopsPanel.FadeMenuItem.lock.rawValue)?.state, .on)
        XCTAssertEqual(wave.fadeInStart, 8, "locked again: the fade in starts at the start time")
        type(panel.startField, "10")
        type(panel.endField, "55")
        await assertEventually { self.panel.startTime == 10 && self.panel.endTime == 55 }
        await answered()
        XCTAssertEqual(wave.fadeInStart, 10, "the locked fade in moves with the start time")
        XCTAssertEqual(wave.fadeOutEnd, 55, "the locked fade out moves with the end time")
        // The fade length handles sit where the fades are drawn.
        let handle = wave.waveRect.minY + 2
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(30), y: handle))
        XCTAssertEqual(wave.dragging, .fadeIn)
        wave.endDrag()
    }

    /// The edits made in the tab produce the timing fields of the golden kind edit that the
    /// engine's real-audio test plays sample by sample (`command_set_audio_timing.json`).
    func testTheTabBuildsTheGoldenTimingKind() async throws {
        await showIntro()
        type(panel.startField, "0.25")
        await assertEventually { self.panel.startTime == 0.25 }
        await answered()
        type(panel.endField, "1.75")
        await assertEventually { self.panel.endTime == 1.75 }
        await answered()
        await addSlice(at: 0.5, expect: 1)
        await addSlice(at: 1, expect: 2)
        panel.editSliceCount(0)
        type(panel.sliceCountField, "3")
        await assertEventually { self.panel.sliceMarks.first?.playCount == 3 }
        await answered()
        panel.editSliceCount(2)
        type(panel.sliceCountField, "2")
        await assertEventually { self.panel.playCount == 2 }
        await answered()
        panel.fadeCheck.state = .on
        fire(panel.fadeCheck)
        await assertEventually { self.panel.fadeIn == 0.375 }
        await answered()
        let top = wave.waveRect.minY + 2
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0.625), y: top))
        wave.drag(toX: wave.scale.x(0.35), y: top)
        wave.endDrag()
        await assertEventually { self.panel.fadeIn == 0.1 }
        await answered()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(1.375), y: top))
        wave.drag(toX: wave.scale.x(1.55), y: top)
        wave.endDrag()
        await assertEventually { self.panel.fadeOut == 0.2 }
        await answered()
        vc.sendTimeLoops(.fades(fadeIn: nil, fadeOut: nil, curve: "s_curve"))
        await assertEventually { self.panel.fadeCurve == "s_curve" }
        await answered()
        let golden = try XCTUnwrap(
            Fixtures.json("client", "command_set_audio_timing")["command"]?["property"]?["value"])
        let sent = try XCTUnwrap(normalised(modelKind))
        for key in ["start_time", "end_time", "slices", "last_slice_play_count", "fade_in", "fade_out"] {
            XCTAssertEqual(sent[key], normalised(golden[key]), key)
        }
    }

    /// SM-01: in Show Mode no slice or fade control acts.
    func testShowModeLocksSlicesAndFades() async {
        await showIntro()
        await addSlice(at: 10, expect: 1)
        wave.click(atX: wave.scale.x(20))
        vc.isLocked = true
        for c in [panel.addSliceButton, panel.deleteSlicesButton, panel.fadeCheck, panel.fadeCurvePopup] as [NSControl]
        {
            XCTAssertFalse(c.isEnabled)
        }
        let sent = kinds.count
        panel.addSlice()
        panel.deleteSlices()
        panel.editSliceCount(0)
        XCTAssertNil(panel.editingSlice)
        XCTAssertFalse(wave.beginDrag(atX: wave.scale.x(10)))
        XCTAssertEqual(kinds.count, sent)
    }

    /// The drawn fade shape is core's documented curve: 0 and 1 at the ends, its known midpoints.
    func testTheDrawnFadeShapeIsCoresCurve() {
        for curve in ["linear", "s_curve", "equal_power", "logarithmic", "exponential"] {
            XCTAssertEqual(WaveformView.shape(curve, 0), 0, accuracy: 1e-12, curve)
            XCTAssertEqual(WaveformView.shape(curve, 1), 1, accuracy: 1e-12, curve)
        }
        XCTAssertEqual(WaveformView.shape("equal_power", 0.5), sin(Double.pi / 4), accuracy: 1e-12)
        XCTAssertEqual(WaveformView.shape("s_curve", 0.25), (1 - cos(Double.pi / 4)) / 2, accuracy: 1e-12)
        XCTAssertLessThan(WaveformView.shape("exponential", 0.5), 0.05)
        XCTAssertGreaterThan(WaveformView.shape("logarithmic", 0.5), 0.95)
    }
}

// MARK: Show-file helpers (also used by the other inspector and window tests)

/// Rewrites the workspace of the show file at `url`.
func editShow(_ url: URL, _ edit: (inout JSONValue) -> Void) throws {
    var file = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
    var ws = try XCTUnwrap(file["workspace"])
    edit(&ws)
    file.set("workspace", ws)
    try file.text().write(to: url, atomically: true, encoding: .utf8)
}

// MARK: Clicks and sections in the waveform

/// A click in the Time & Loops waveform moves where an Audio cue plays, and a drag selects a section
/// (#711's flows), done as the operator does them in a workspace window on the real engine: real
/// mouse events on the waveform view, keys through the app's key handling. What is checked is what
/// the window shows: the position line, the shaded section, the row's state mark, the play line and
/// the cue's times as the engine reports them, the trims and slice markers.
extension PlayheadFlowTests {
    private var loops: TimeLoopsPanel { wc.inspector.timeLoops }
    private var waveView: WaveformView { loops.waveform }

    /// Audio cues of a `seconds` tone each, added after the last row; probed unless `probed` is false.
    private func waveTones(_ count: Int, seconds: Double = 30, probed: Bool = true) async throws -> [ModelID] {
        let dir = try XCTUnwrap(try tempFiles(["x.txt"]).first).deletingLastPathComponent()
        var urls: [URL] = []
        for i in 0..<count {
            let url = dir.appendingPathComponent("wave-\(UUID().uuidString)-\(i).wav")
            try writeWAV(url, seconds: seconds)
            urls.append(url)
        }
        let ids = await wc.editor.addFiles(urls, parent: nil, index: wc.cueList.roots.count)
        XCTAssertEqual(ids.count, count)
        if probed {
            await assertEventually("probed") {
                try? await self.play(0.01)
                return ids.allSatisfy { self.store.mediaDurations[$0]?.file != nil }
            }
        }
        return ids
    }

    /// `id` selected and its Time & Loops tab shown; with `drawn`, once its waveform is drawn.
    private func showWaveform(_ id: ModelID, drawn: Bool = true) async {
        wc.cueList.selectAsUser([id])
        await assertEventually("the inspector shows it") { self.wc.inspector.selection == [id] }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        // The window the inspector is in: the workspace's, or its own once popped out.
        waveView.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(waveView.bounds.width, 300, "the waveform is laid out")
        if drawn { await waveformDrawn() }
    }

    private func waveformDrawn() async {
        repeat { await loops.loading?.value } while loops.reloadPending
        await assertEventually("the waveform is drawn") {
            self.waveView.peaks.map { $0.start == self.loops.visible.start && $0.end == self.loops.visible.end }
                ?? false
        }
    }

    private func waveX(_ t: Double) -> CGFloat { waveView.scale.x(t) }

    private func waveMouse(_ type: NSEvent.EventType, x: CGFloat, y: CGFloat? = nil, clicks: Int = 1) -> NSEvent {
        let p = waveView.convert(NSPoint(x: x, y: y ?? WaveformView.rulerHeight + 30), to: nil)
        return NSEvent.mouseEvent(
            with: type, location: p, modifierFlags: [], timestamp: 0, windowNumber: waveView.window?.windowNumber ?? 0,
            context: nil, eventNumber: 0, clickCount: clicks, pressure: 1)!
    }

    /// A press at `x` (view points; `y` from the view's top) handed to what the window has under it,
    /// which must be the waveform.
    private func pressWave(x: CGFloat, y: CGFloat? = nil, clicks: Int = 1) {
        let e = waveMouse(.leftMouseDown, x: x, y: y, clicks: clicks)
        guard let content = waveView.window?.contentView,
            let target = content.hitTest(content.convert(e.locationInWindow, from: nil))
        else { return XCTFail("nothing under the pointer") }
        XCTAssertTrue(target === waveView, "the press lands on the waveform, not on \(target)")
        target.mouseDown(with: e)
    }

    private func clickWave(at t: Double) {
        pressWave(x: waveX(t))
        waveView.mouseUp(with: waveMouse(.leftMouseUp, x: waveX(t)))
    }

    /// A press at `fromX`, moved through each of `xs` and let go at the last (view points): the
    /// moves and the release go to the waveform, as AppKit sends a drag to the view it began on.
    private func dragWave(fromX: CGFloat, through xs: [CGFloat], y: CGFloat? = nil) {
        pressWave(x: fromX, y: y)
        for x in xs { waveView.mouseDragged(with: waveMouse(.leftMouseDragged, x: x, y: y)) }
        waveView.mouseUp(with: waveMouse(.leftMouseUp, x: xs.last ?? fromX, y: y))
    }

    private func dragWave(from a: Double, to b: Double) {
        dragWave(fromX: waveX(a), through: [waveX((a + b) / 2), waveX(b)])
    }

    /// A key as the app's key monitor gets it; what it passes on goes to the window.
    private func waveKey(_ chars: String, code: UInt16, _ flags: NSEvent.ModifierFlags = []) throws {
        let e = try key(chars, code: code, flags, windowNumber: waveView.window?.windowNumber ?? 0)
        if let passed = app.handleKeyDown(e) { waveView.window?.sendEvent(passed) }
    }

    private func shiftI() throws { try waveKey("I", code: 34, .shift) }
    private func shiftO() throws { try waveKey("O", code: 31, .shift) }
    private func keyM() throws { try waveKey("m", code: 46) }

    /// Space (GO) from `id`'s waveform, then a tenth of a second. GO moves the selection on, so `id` is
    /// selected again, as the operator does to see its waveform.
    private func goFromWaveform(_ id: ModelID) async throws {
        let before = goes()
        try waveKey(" ", code: 49)
        await assertEventually("GO was sent") { self.goes() == before + 1 }
        await sync()
        try await play(0.1)
        await showWaveform(id)
    }

    /// The positions the app asked cues to play from, in order.
    private var seeks: [Double] {
        wire.sent.compactMap { if case .transport(_, .seek(_, let p)) = $0 { return p } else { return nil } }
    }

    /// The `count`th seek has gone out and the engine has run it.
    private func seekRun(_ count: Int) async {
        await assertEventually("the seek went out") { self.seeks.count == count }
        await sync()
    }

    /// The state mark drawn in `id`'s row, as its label; nil when it shows none.
    private func rowMark(_ id: ModelID) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard let cell = ov.view(atColumn: col, row: ov.row(forItem: node), makeIfNecessary: true) as? CueCell,
            !cell.images[1].isHidden
        else { return nil }
        return cell.images[1].accessibilityLabel()
    }

    /// The engine reports `id` playing within `tolerance` of `expected` seconds into its file, and the
    /// play line is drawn there.
    private func playsAt(
        _ id: ModelID, _ expected: Double, tolerance: Double = 0.3, file: StaticString = #filePath,
        line: UInt = #line
    ) async {
        await assertEventually("plays at \(expected) s", file: file, line: line) {
            guard let p = self.store.progress[id]?.position else { return false }
            return abs(p - expected) <= tolerance
        }
        XCTAssertEqual(
            waveView.playhead, store.progress[id]?.position, "the play line is drawn there", file: file, line: line)
    }

    /// The columns (view points) of the drawn waveform, along the top of the waves, whose colour
    /// `matches`.
    private func drawnColumns(_ matches: (NSColor) -> Bool) throws -> [CGFloat] {
        let rep = try renderView(waveView)
        let s = CGFloat(rep.pixelsWide) / waveView.bounds.width
        let y = Int((WaveformView.rulerHeight + 4) * s)
        return (0..<rep.pixelsWide).compactMap { px in
            guard let c = rep.colorAt(x: px, y: y)?.usingColorSpace(.sRGB), matches(c) else { return nil }
            return (CGFloat(px) + 0.5) / s
        }
    }

    /// The yellow position line is drawn at `x`.
    private func lineDrawn(at x: CGFloat) throws -> Bool {
        try drawnColumns { $0.redComponent > 0.7 && $0.greenComponent > 0.6 && $0.blueComponent < 0.4 }.contains {
            abs($0 - x) <= 1
        }
    }

    /// The span of the waves drawn with the section's light wash, or nil.
    private func shadedSpan(awayFrom lineX: CGFloat? = nil) throws -> ClosedRange<CGFloat>? {
        // The wash over the dark waves is a dull yellow: red and green well above blue, dimmer than a line.
        let shaded = try drawnColumns {
            (0.1..<0.5).contains($0.redComponent) && (0.1..<0.5).contains($0.greenComponent)
                && $0.blueComponent < 0.25
        }
        let wash = shaded.filter { column in lineX.map { abs(column - $0) > 2 } ?? true }
        guard let a = wash.min(), let b = wash.max() else { return nil }
        return a...b
    }

    /// The trims typed in their fields.
    private func typeWaveTrims(start: String?, end: String?) async {
        for (field, text) in [(loops.startField, start), (loops.endField, end)] {
            guard let text else { continue }
            field.stringValue = text
            loops.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field))
        }
        await assertEventually("the trims are set") { self.wc.inspector.pendingKinds.isEmpty }
    }

    /// Slice `index`'s play count typed over its drawn number after a double-click there.
    private func typeSliceCount(_ index: Int, _ text: String) async {
        let r = waveView.countRect(index)
        pressWave(x: r.midX, y: r.midY, clicks: 1)
        waveView.mouseUp(with: waveMouse(.leftMouseUp, x: r.midX, y: r.midY))
        pressWave(x: r.midX, y: r.midY, clicks: 2)
        waveView.mouseUp(with: waveMouse(.leftMouseUp, x: r.midX, y: r.midY, clicks: 2))
        XCTAssertFalse(loops.sliceCountField.isHidden, "the count opens for typing")
        loops.sliceCountField.stringValue = text
        loops.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: loops.sliceCountField))
        await assertEventually("the count is taken") { self.wc.inspector.pendingKinds.isEmpty }
    }

    private var runningMark: String { loc("cue.state.running") }

    // MARK: Flows

    func testIdleCueClickShowsTheLineAndTheCueLoadedAndGoPlaysFromThere() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        XCTAssertNil(rowMark(id), "idle")
        clickWave(at: 12)
        XCTAssertEqual(waveView.insertion ?? -1, 12, accuracy: 0.05, "the line is where the click was")
        XCTAssertTrue(try lineDrawn(at: waveX(12)), "and drawn there")
        await seekRun(1)
        XCTAssertEqual(seeks.last ?? -1, 12, accuracy: 0.05)
        await assertEventually("the row shows the cue loaded") { self.rowMark(id) == loc("cue.state.loaded") }
        XCTAssertTrue(wc.window?.firstResponder === waveView, "the waveform has the focus; GO still works")
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(0.4)
        await playsAt(id, 12.5)
        XCTAssertEqual(rowMark(id), runningMark)
    }

    /// Clicking around the waves faster than the double-click time: a click that follows another
    /// within it carries a click count of 2 or 3, and still moves the cue and the line each time.
    func testClicksFasterThanTwiceASecondEachMoveTheCueAndLeaveOneLine() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        clickWave(at: 12)
        // The engine reports the first stand before the other clicks reach it, the order a busy host
        // gives: that report reaches the app after the last click, and the line passes from the click
        // to the engine's stand. The engine reports at most 30 times a second of the show's time,
        // which this test's engine moves only when told.
        await seekRun(1)
        for (n, t) in [(2, 20.0), (3, 8.0), (2, 25.0)] {
            pressWave(x: waveX(t), clicks: n)
            waveView.mouseUp(with: waveMouse(.leftMouseUp, x: waveX(t), clicks: n))
            XCTAssertEqual(waveView.insertion ?? -1, t, accuracy: 0.05, "click \(n) moved the line")
        }
        await seekRun(4)
        XCTAssertEqual(seeks.map { ($0 * 10).rounded() / 10 }, [12, 20, 8, 25])
        try await play(0.1)  // the engine's next report: where it stands now, after the last click
        await assertEventually("the row shows the cue loaded") { self.rowMark(id) == loc("cue.state.loaded") }
        // The click's own line, or the engine's stand once it has reported an earlier click's point
        // after the last click (which hands the line over): one line, drawn at the last click.
        await assertEventually("one line, at the last click") {
            abs(((self.waveView.playhead ?? self.waveView.insertion) ?? -1) - 25) < 0.1
        }
        XCTAssertTrue(try lineDrawn(at: waveX(25)))
        for t in [12.0, 20, 8] { XCTAssertFalse(try lineDrawn(at: waveX(t)), "no line left at \(t)") }
        // The late report of the first click did not take the click's point away: the keys still act there.
        try shiftI()
        await assertEventually("Shift-I sets the start at the last click") { self.loops.startTime == 25 }
    }

    func testACueLoadedToATimeByALoadCueShowsThePositionLineThere() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        XCTAssertNil(waveView.playhead, "nothing is loaded yet")
        let load: ModelID = "00000000-0000-0000-0000-0000000000d3"
        var cue = try XCTUnwrap(NewCueKind.load.cueJSON(id: load, patch: nil))
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("target", .string(id.raw))
        kind.set("load_to_time", .double(7))
        cue.set("kind", kind)
        let lists = try XCTUnwrap(store.model?.cueLists.first)
        let added = await store.send(command: .addCue(cue, list: lists.id, parent: nil, index: lists.cues.count))
        guard case .success = added else { return XCTFail("add the Load cue") }
        await assertEventually("the Load cue is in") { self.store.model?.cue(load) != nil }
        await app.perform(.startSelected, on: wc, cues: [load]).value
        await assertEventually("the cue is loaded") { self.rowMark(id) == loc("cue.state.loaded") }
        await assertEventually("the position line is at the loaded time") {
            try? await self.play(0.01)
            return abs((self.waveView.playhead ?? -1) - 7) < 0.05
        }
        XCTAssertTrue(try lineDrawn(at: waveX(7)) || waveView.playhead != nil, "and drawn there")
        try await goFromWaveform(id)
        try await play(0.4)
        await playsAt(id, 7.4)
    }

    func testPlayingOrPreviewingCueClickJumpsThereAndPlaysOnWithItsTimesFromThere() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(1.9)
        await playsAt(id, 2)
        clickWave(at: 20)
        await seekRun(1)
        XCTAssertEqual(rowMark(id), runningMark, "no stop")
        try await play(0.5)
        await playsAt(id, 20.5)
        XCTAssertEqual(rowMark(id), runningMark)
        let times = try XCTUnwrap(store.progress[id])
        XCTAssertEqual(times.elapsed, 20.5, accuracy: 0.3, "the elapsed time goes on from the clicked point")
        XCTAssertEqual(times.remaining ?? -1, 9.5, accuracy: 0.3)
        try await play(1)
        await playsAt(id, 21.5)
        // A preview moved by a click plays on: it is not ended.
        _ = await store.transport(.hardStop(cue: id))
        try await play(0.2)
        await assertEventually("stopped") { self.rowMark(id) == nil }
        try waveKey("v", code: 9)
        await assertEventually("previewing") { self.store.previewing.contains(id) }
        try await play(1)
        clickWave(at: 15)
        await seekRun(2)
        try await play(1)
        XCTAssertTrue(store.previewing.contains(id), "the preview goes on")
    }

    func testPausedCueClickMovesThePlayLineAndResumePlaysFromThere() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(1.9)
        try waveKey("p", code: 35)
        await assertEventually("paused") { self.rowMark(id) == loc("cue.state.paused") }
        clickWave(at: 20)
        await seekRun(1)
        // Progress goes out as device time moves; the virtual clock stands still until told.
        try await play(0.1)
        await playsAt(id, 20, tolerance: 0.05)
        try await play(1)
        await playsAt(id, 20, tolerance: 0.05)
        XCTAssertEqual(rowMark(id), loc("cue.state.paused"), "it stays paused")
        try waveKey("p", code: 35)
        try await play(0.5)
        await playsAt(id, 20.5)
        XCTAssertEqual(rowMark(id), runningMark)
    }

    /// The inspector popped out into its own window, the key one, with its waveform focused: M adds a
    /// slice marker there, and a cue hotkey on M fires nothing (the waveform's keys come first, as docked).
    func testWithTheInspectorPoppedOutMOnTheWaveformAddsASliceAndFiresNoCueHotkey() async throws {
        let ids = try await waveTones(2)
        guard
            case .success = await store.send(
                command: .setProperty(ids[1], .triggers(hotkey: KeyChord("m").hotkeyJSON, enabled: true)))
        else { return XCTFail("hotkey") }
        await assertEventually("the hotkey is on") {
            self.store.model?.cueHotkeys.contains { $0.cue == ids[1] } == true
        }
        wc.popOutInspector(present: false)
        let popped = try XCTUnwrap(wc.inspectorWindow?.window)
        app.keyWindow = { popped }
        await showWaveform(ids[0])
        XCTAssertTrue(waveView.window === popped, "the waveform is in the inspector's window")
        clickWave(at: 10)
        XCTAssertTrue(popped.firstResponder === waveView, "the waveform has the focus")
        try keyM()
        await assertEventually("a marker at 10 s") { self.waveView.sliceMarks == [10] }
        try await play(0.2)
        XCTAssertFalse(
            wire.sent.contains { if case .hotkey = $0 { return true } else { return false } }, "no hotkey sent")
        XCTAssertNotEqual(store.cueStates[ids[1]]?.state, .running, "the hotkey's cue did not start")
    }

    func testLoopingSliceClickInALaterSliceOrInsideTheLoopPlaysFromThereAndTheLoopStillLoops() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        clickWave(at: 10)
        try keyM()
        await assertEventually("a marker at 10 s") { self.waveView.sliceMarks == [10] }
        await typeSliceCount(0, "\u{221E}")
        XCTAssertEqual(loops.sliceMarks.first?.playCount, 0, "slice 1 loops until devamped")
        clickWave(at: 2)
        await seekRun(2)
        try await goFromWaveform(id)
        try await play(0.9)
        await playsAt(id, 3)
        clickWave(at: 4)
        await seekRun(3)
        try await play(3)
        await playsAt(id, 7)
        try await play(5)
        await playsAt(id, 2, tolerance: 0.4)
        try await play(10)
        await playsAt(id, 2, tolerance: 0.4)
        clickWave(at: 15)
        await seekRun(4)
        try await play(1)
        await playsAt(id, 16)
        XCTAssertEqual(rowMark(id), runningMark)
    }

    /// A fast second click along the bottom of the waves but away from a slice's drawn count is a
    /// click like the first: it moves the line and does not open the count for typing.
    func testAFastClickBesideASlicesCountMovesTheLine() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        clickWave(at: 10)
        try keyM()
        await assertEventually("a marker at 10 s") { self.waveView.sliceMarks == [10] }
        let count = waveView.countRect(0)
        let (x, y) = (waveX(1), count.midY)
        XCTAssertFalse(count.contains(NSPoint(x: x, y: y)), "the click is beside the count")
        for n in [1, 2] {
            pressWave(x: x, y: y, clicks: n)
            waveView.mouseUp(with: waveMouse(.leftMouseUp, x: x, y: y, clicks: n))
        }
        XCTAssertTrue(loops.sliceCountField.isHidden, "the count is not opened")
        XCTAssertEqual(waveView.insertion ?? -1, 1, accuracy: 0.05, "the line moved to the click")
    }

    func testSlicedCueClickInsideACountThreeSlicePlaysThatPassThenTwoMore() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        clickWave(at: 10)
        try keyM()
        await assertEventually("a marker at 10 s") { self.waveView.sliceMarks == [10] }
        await typeSliceCount(0, "3")
        clickWave(at: 0.5)
        await seekRun(2)
        try await goFromWaveform(id)
        try await play(0.9)
        clickWave(at: 6)
        await seekRun(3)
        try await play(3)
        await playsAt(id, 9, tolerance: 0.4)
        try await play(2)
        await playsAt(id, 1, tolerance: 0.4)
        try await play(10)
        await playsAt(id, 1, tolerance: 0.4)
        try await play(10)
        await playsAt(id, 11, tolerance: 0.4)
    }

    func testClickInTheDimmedPartsPlacesTheLineThereAndLoadsOrJumpsToTheNearestTrim() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await typeWaveTrims(start: "5", end: "20")
        clickWave(at: 2)
        XCTAssertEqual(waveView.insertion ?? -1, 2, accuracy: 0.05, "the line goes where clicked")
        XCTAssertTrue(try lineDrawn(at: waveX(2)))
        await seekRun(1)
        await assertEventually("loaded") { self.rowMark(id) == loc("cue.state.loaded") }
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(0.4)
        await playsAt(id, 5.5)
        clickWave(at: 25)
        XCTAssertEqual(waveView.insertion ?? -1, 25, accuracy: 0.05)
        await seekRun(2)
        try await play(0.5)
        await assertEventually("nothing is left past the end time: the cue ends") { self.rowMark(id) == nil }
    }

    func testPreWaitClickEndsTheWaitAndPostWaitClickMovesOnlyTheSound() async throws {
        let ids = try await waveTones(3)
        let (waiting, posting, next) = (ids[0], ids[1], ids[2])
        _ = await store.setProperty(waiting, .preWait(5))
        _ = await store.setProperty(posting, .postWait(3))
        _ = await store.setProperty(posting, .continueMode("auto_continue"))
        await sync()
        await showWaveform(waiting)
        _ = await store.transport(.start(cue: waiting))
        try await play(1)
        await assertEventually("pre-waiting") { self.rowMark(waiting) == loc("cue.state.preWaiting") }
        clickWave(at: 12)
        await seekRun(1)
        await assertEventually("the pre-wait ended: it plays") { self.rowMark(waiting) == self.runningMark }
        try await play(0.5)
        await playsAt(waiting, 12.5)

        await showWaveform(posting)
        _ = await store.transport(.start(cue: posting))
        try await play(1)
        clickWave(at: 20)
        await seekRun(2)
        try await play(0.5)
        await playsAt(posting, 20.5)
        try await play(1.2)
        XCTAssertNil(rowMark(next), "the post-wait still counts from the start: not yet at 2.7 s")
        try await play(0.5)
        await assertEventually("the auto-continue fired at 3 s") { self.rowMark(next) == self.runningMark }
        XCTAssertLessThan(store.progress[next]?.elapsed ?? 99, 0.5, "started once, just now")
        XCTAssertEqual(rowMark(posting), runningMark, "its sound plays on from the clicked point")
    }

    func testZoomedAndScrolledClickOrDragUsesTheTimeUnderThePointerAndTheViewStays() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        loops.zoom(by: 1.0 / 3, anchor: 0)
        loops.pan(bySeconds: 10)
        await waveformDrawn()
        let shown = loops.visible
        XCTAssertEqual(shown.start, 10, accuracy: 1e-9)
        XCTAssertEqual(shown.end, 20, accuracy: 1e-9)
        clickWave(at: 15)
        XCTAssertEqual(waveView.insertion ?? -1, 15, accuracy: 0.02)
        await seekRun(1)
        XCTAssertEqual(seeks.last ?? -1, 15, accuracy: 0.02)
        await assertEventually("loaded") { self.rowMark(id) == loc("cue.state.loaded") }
        XCTAssertTrue(loops.visible == shown, "no scroll or zoom")
        dragWave(from: 12, to: 14)
        let section = try XCTUnwrap(waveView.selection)
        XCTAssertEqual(section.lowerBound, 12, accuracy: 0.02)
        XCTAssertEqual(section.upperBound, 14, accuracy: 0.02)
        XCTAssertTrue(loops.visible == shown, "no scroll or zoom")
    }

    func testPressOnAHandleOrACountAndDragMovesItAndNotThePlaybackNorASection() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        dragWave(fromX: waveX(0) + 1, through: [waveX(1.5), waveX(3)])
        await assertEventually("the start moved") { self.loops.startTime == 3 }
        dragWave(fromX: waveX(30) - 1, through: [waveX(27), waveX(25)])
        await assertEventually("the end moved") { self.loops.endTime == 25 }
        XCTAssertEqual(seeks, [], "nothing moved the playback")
        XCTAssertNil(waveView.selection)
        XCTAssertNil(waveView.insertion)
        XCTAssertNil(rowMark(id), "not loaded")
        clickWave(at: 10)
        try keyM()
        await assertEventually("a marker at 10 s") { self.waveView.sliceMarks == [10] }
        await seekRun(1)
        let afterMarker = seeks.count
        dragWave(fromX: waveX(10), through: [waveX(11), waveX(12)])
        await assertEventually("the marker moved") { self.loops.sliceMarks.map(\.time) == [12] }
        loops.fadeCheck.performClick(nil)
        await assertEventually("fades on") { self.loops.fadeIn == 1 }
        let band = waveView.waveRect.minY + 2
        dragWave(fromX: waveX(4), through: [waveX(5), waveX(6)], y: band)
        await assertEventually("the fade-in moved") { self.loops.fadeIn == 3 }
        let count = waveView.countRect(0)
        dragWave(fromX: count.midX, through: [count.midX + 40], y: count.midY)
        XCTAssertEqual(seeks.count, afterMarker, "no handle, marker, fade or count press moved the playback")
        XCTAssertNil(waveView.selection, "nor selected a section")
        await typeSliceCount(0, "2")
        XCTAssertEqual(loops.sliceMarks.first?.playCount, 2, "the count is edited as before")
        XCTAssertEqual(seeks.count, afterMarker)
    }

    func testDragAcrossTheWaveformShadesTheSectionAndDoesNotMoveThePlayback() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(1.9)
        dragWave(from: 20, to: 10)
        let section = try XCTUnwrap(waveView.selection, "dragged right to left")
        XCTAssertEqual(section.lowerBound, 10, accuracy: 0.05)
        XCTAssertEqual(section.upperBound, 20, accuracy: 0.05)
        let shaded = try XCTUnwrap(try shadedSpan(), "the section is shaded")
        XCTAssertEqual(shaded.lowerBound, waveX(10), accuracy: 1.5)
        XCTAssertEqual(shaded.upperBound, waveX(20), accuracy: 1.5)
        XCTAssertEqual(seeks, [], "a drag sends no seek")
        try await play(0.5)
        await playsAt(id, 2.5)
        dragWave(from: 4, to: 8)
        XCTAssertEqual(waveView.selection?.lowerBound ?? -1, 4, accuracy: 0.05, "left to right")
        XCTAssertEqual(waveView.selection?.upperBound ?? -1, 8, accuracy: 0.05)

        // Zoomed to the first 10 s, a drag past the right edge scrolls on and stops at the file's end.
        loops.zoom(by: 1.0 / 3, anchor: 0)
        await waveformDrawn()
        let width = waveView.bounds.width
        // Well past the edge, each move scrolls at most a quarter of the view.
        dragWave(fromX: waveX(5), through: Array(repeating: width * 1.5, count: 30))
        XCTAssertEqual(loops.visible.end, 30, accuracy: 1e-9, "scrolled to the end of the file and stopped")
        XCTAssertEqual(loops.visible.end - loops.visible.start, 10, accuracy: 1e-9, "not zoomed")
        XCTAssertEqual(waveView.selection?.lowerBound ?? -1, 5, accuracy: 0.05)
        XCTAssertEqual(waveView.selection?.upperBound ?? -1, 30, accuracy: 0.001, "to the file's end")
        await waveformDrawn()
        dragWave(fromX: waveX(25), through: Array(repeating: -width / 2, count: 30))
        XCTAssertEqual(loops.visible.start, 0, accuracy: 1e-9, "back to the start and stopped")
        XCTAssertEqual(waveView.selection?.lowerBound ?? -1, 0, accuracy: 0.001)
        XCTAssertEqual(waveView.selection?.upperBound ?? -1, 25, accuracy: 0.05)
        XCTAssertEqual(seeks, [])
        await waveformDrawn()
    }

    func testADragShorterThanFiftyMillisecondsIsAPlainClick() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        dragWave(fromX: waveX(12), through: [waveX(12.02), waveX(12.03)])
        XCTAssertNil(waveView.selection, "too short for a section")
        XCTAssertEqual(waveView.insertion ?? -1, 12, accuracy: 0.03)
        await seekRun(1)
        await assertEventually("loaded") { self.rowMark(id) == loc("cue.state.loaded") }
    }

    /// W1: a hand moves a pixel or two between press and release. On a long file that is far more
    /// than 50 ms, and it made a section (no seek) out of what the user meant as a click.
    func testQuickClicksWithAPixelOfHandMovementEachMoveTheCueOnALongFile() async throws {
        let id = try await waveTones(1, seconds: 600)[0]
        await showWaveform(id)
        var wanted: [Double] = []
        for (t, dx) in [(100.0, 2.0), (300.0, -2.0), (450.0, 1.0)] {
            let x = waveX(t)
            XCTAssertGreaterThan(
                abs(waveView.scale.seconds(x + dx) - t), WaveformView.minLength, "a pixel is over minLength here")
            dragWave(fromX: x, through: [x + dx])
            XCTAssertNil(waveView.selection, "a pixel of movement is no section")
            XCTAssertEqual(waveView.insertion ?? -1, t, accuracy: 1, "click at \(t) landed")
            wanted.append(t)
        }
        await seekRun(3)
        XCTAssertEqual(seeks.map { ($0 / 10).rounded() * 10 }, wanted.map { ($0 / 10).rounded() * 10 })
        dragWave(fromX: waveX(200), through: [waveX(200) + WaveformView.dragSlop + 6])
        XCTAssertNotNil(waveView.selection, "a real drag still makes a section")
    }

    /// W1, while the cue PLAYS: the same pixel or two of hand movement between press and release, on
    /// a long file, with the play line running: each click moves the playback position to where it
    /// was pressed, the cue plays on from there (no stop, no section), and the play line is drawn there.
    func testQuickClicksWithAPixelOfHandMovementWhileTheCuePlaysEachMoveThePlaybackWhereClicked() async throws {
        let id = try await waveTones(1, seconds: 600)[0]
        await showWaveform(id)
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(1)
        XCTAssertEqual(rowMark(id), runningMark)
        // Seconds a pixel is worth here, so the check is the click's own pixel and not a loose bound.
        let pixel = abs(waveView.scale.seconds(waveX(100) + 1) - 100)
        XCTAssertGreaterThan(pixel, WaveformView.minLength, "a pixel is over minLength: it once made a section")
        var wanted: [Double] = []
        for (n, (t, dx)) in [(100.0, 2.0), (300.0, -2.0), (450.0, 1.0), (120.0, 2.0), (310.0, -1.0)].enumerated() {
            let x = waveX(t)
            dragWave(fromX: x, through: [x + dx])
            XCTAssertNil(waveView.selection, "a pixel of movement is no section (click \(n + 1))")
            wanted.append(t)
            await seekRun(n + 1)
            try await play(0.2)
            await playsAt(id, t + 0.2, tolerance: 0.9 * pixel)
            XCTAssertEqual(rowMark(id), runningMark, "it plays on: click \(n + 1) did not stop it")
        }
        XCTAssertEqual(seeks.map { ($0 / 10).rounded() * 10 }, wanted.map { ($0 / 10).rounded() * 10 })
    }

    /// The status cell of a cue's row, laid out.
    private func statusCell(_ cue: ModelID) throws -> CueCell {
        let ov = wc.cueList.outlineView
        let node = try XCTUnwrap(wc.cueList.node(cue))
        let column = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        return try XCTUnwrap(ov.view(atColumn: column, row: ov.row(forItem: node), makeIfNecessary: true) as? CueCell)
    }

    /// U4: Esc while an Audio cue plays. The cue fades out, and its row shows the turning dots in the plain
    /// text colour (white on the dark list) in place of any still mark, also when the row is selected.
    func testAPanickedAudioCueShowsTheWhiteTurningDotsInItsRow() async throws {
        let id = try await waveTones(1, seconds: 60)[0]
        _ = await store.transport(.start(cue: id))
        try await play(0.3)
        let before = try statusCell(id)
        XCTAssertFalse(before.showsDots, "playing: the still mark")
        XCTAssertEqual(before.drawnMark(1)?.icon, .stateRunning)
        _ = await store.transport(.panic)
        try await play(0.2)
        XCTAssertEqual(store.cueStates[id]?.state, .stopping, "the panic fade is under way")
        // No row selected: a selected row in the key window draws its marks in the selection's text colour.
        wc.cueList.outlineView.deselectAll(nil)
        let cell = try statusCell(id)
        XCTAssertTrue(cell.showsDots, "the turning dots")
        XCTAssertFalse(cell.fadingDots.isHidden)
        XCTAssertNil(cell.images[1].image, "no still mark under them (not the old yellow one)")
        XCTAssertEqual(cell.fadingDots.colour, NSColor.labelColor, "white, not yellow")
        wc.cueList.selectAsUser([id])
        await assertEventually { self.wc.inspector.selection == [id] }
        XCTAssertTrue(try statusCell(id).showsDots, "still the dots with the row selected")
    }

    /// U4: an Audio cue playing and a Fade fading it. The target's row keeps its playing mark (no dots),
    /// the Fade's own row is a playing one too, and the Active Cues rows draw no state mark at all.
    func testAFadeFadingAPlayingCueLeavesItsRowShowingPlaying() async throws {
        let id = try await waveTones(1, seconds: 60)[0]
        wc.cueList.selectAsUser([id])
        await assertEventually { self.wc.inspector.selection == [id] }
        let made = await wc.editor.add(.fade)
        let fade = try XCTUnwrap(made)
        await assertEventually("the Fade aims at the Audio cue") {
            self.store.model?.cue(fade)?.raw["kind"]?["target"]?.stringValue == id.raw
        }
        let levels = JSONValue.object(["master_db": .double(-30), "output_db": .array([]), "crosspoints": .array([])])
        for edit in [CueProperty.duration(20), .kindFields(["stop_target_when_done": .bool(false), "levels": levels])] {
            guard case .success = await store.send(command: .setProperty(fade, edit)) else {
                return XCTFail("\(edit)")
            }
        }
        _ = await store.transport(.start(cue: id))
        try await play(0.3)
        _ = await store.transport(.start(cue: fade))
        try await play(1)
        XCTAssertEqual(store.cueStates[id]?.state, .fading, "the Fade moves its target")
        XCTAssertEqual(store.cueStates[fade]?.state, .running, "the Fade itself is a running cue")
        // No row selected: a selected row in the key window draws its marks in the selection's text colour.
        wc.cueList.outlineView.deselectAll(nil)
        for (cue, what) in [(id, "the target's row"), (fade, "the Fade's row")] {
            let cell = try statusCell(cue)
            XCTAssertFalse(cell.showsDots, "\(what): no dots")
            XCTAssertTrue(cell.fadingDots.isHidden, what)
            XCTAssertEqual(cell.drawnMark(1)?.icon, .stateRunning, "\(what): the playing mark")
            XCTAssertEqual(cell.drawnMark(1)?.colour, NSColor.systemGreen, what)
            XCTAssertEqual(cell.images[1].accessibilityLabel(), loc("cue.state.running"), what)
        }
        wc.cueList.selectAsUser([id])
        await assertEventually { self.wc.inspector.selection == [id] }
        XCTAssertFalse(try statusCell(id).showsDots, "selected: still the playing mark")

        // Active Cues: both cues are listed and no row draws a state mark.
        let table = wc.sidebar.activeTable
        let cells = (0..<table.numberOfRows).compactMap {
            table.view(atColumn: 0, row: $0, makeIfNecessary: true) as? ActiveCueCell
        }
        XCTAssertEqual(cells.count, 2, "the Audio cue and the Fade are listed")
        for cell in cells {
            let marks = allViewsIn(cell).compactMap { $0 as? NSImageView }
            XCTAssertTrue(
                marks.isEmpty,
                "an Active Cues row draws no state picture: \(marks.map { $0.accessibilityLabel() ?? "?" })")
            let stateImages = allViewsIn(cell).compactMap { ($0 as? NSButton)?.image?.accessibilityDescription }
            XCTAssertFalse(stateImages.contains(loc("cue.state.stopping")), "\(stateImages)")
        }
    }

    private func allViewsIn(_ root: NSView) -> [NSView] { [root] + root.subviews.flatMap(allViewsIn) }

    /// A quick click within a few points of either end, or of a slice marker, is a click on the
    /// waves like any other: it moves the cue there and leaves the trims and markers alone.
    func testQuickClicksNearTheEndsAndASliceMarkerSeekAndMoveNoHandle() async throws {
        let id = try await waveTones(1, seconds: 600)[0]
        await showWaveform(id)
        clickWave(at: 300)
        try keyM()
        await assertEventually("a marker at 300") { self.waveView.sliceMarks == [300] }
        await seekRun(1)
        let marker = waveX(300)
        var clicks: [CGFloat] = [waveX(0) + 2, waveX(waveView.endTime) - 3, marker + 3]
        clicks.append(marker - 4)
        for (n, x) in clicks.enumerated() {
            dragWave(fromX: x, through: [x + 1])
            XCTAssertNil(waveView.dragging, "no handle is held after the click")
            XCTAssertEqual(waveView.insertion ?? -1, waveView.scale.seconds(x), accuracy: 1, "click at \(x) landed")
            await seekRun(n + 2)
        }
        XCTAssertEqual(waveView.trimStart, 0)
        XCTAssertNil(waveView.trimEnd)
        XCTAssertEqual(waveView.sliceMarks, [300])
        // A press that moves past the slop still drags the handle.
        XCTAssertTrue(waveView.beginDrag(atX: marker))
        waveView.drag(toX: marker + WaveformView.dragSlop + 20)
        XCTAssertGreaterThan(waveView.sliceMarks[0], 300)
        waveView.endDrag()
    }

    func testWithASectionShiftIAndShiftOCropTheCueToItEachOneUndoStep() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        dragWave(from: 8, to: 16)
        XCTAssertNotNil(waveView.selection)
        try shiftI()
        await assertEventually("the start is the section's left edge") { self.loops.startTime == 8 }
        try shiftO()
        await assertEventually("the end is its right edge") { self.loops.endTime == 16 }
        XCTAssertEqual(loops.startField.stringValue, CueTime.precise(8))
        XCTAssertEqual(loops.endField.stringValue, CueTime.precise(16))
        XCTAssertEqual(seeks, [], "the keys move no playback")
        XCTAssertNil(rowMark(id))
        await wc.editor.undo()
        await assertEventually("one undo takes the end back") { self.loops.endTime == nil }
        XCTAssertEqual(loops.startTime, 8)
        await wc.editor.undo()
        await assertEventually("the next the start") { self.loops.startTime == 0 }
        // No section: the keys act at the clicked point.
        clickWave(at: 5)
        XCTAssertNil(waveView.selection)
        try shiftI()
        await assertEventually { self.loops.startTime == 5 }
        clickWave(at: 25)
        try shiftO()
        await assertEventually { self.loops.endTime == 25 }
    }

    func testWithASectionAddSliceMarksBothEdgesButNotAnEdgeNearATrimOrMarker() async throws {
        await showWaveform(try await waveTones(1)[0])
        dragWave(from: 8, to: 16)
        try keyM()
        await assertEventually("markers on both edges") { self.loops.sliceMarks.map(\.time) == [8, 16] }
        XCTAssertEqual(loops.sliceMarks.map(\.playCount), [1, 1], "the section between them plays once")
        XCTAssertEqual(waveView.sliceMarks, [8, 16], "drawn")
        await wc.editor.undo()
        await assertEventually("one undo step for both") { self.loops.sliceMarks.isEmpty }
        await wc.editor.redo()
        await assertEventually { self.loops.sliceMarks.count == 2 }
        // An edge within 0.05 s of a marker or of a trim gets none; the button does what M does.
        dragWave(from: 16.03, to: 24)
        XCTAssertTrue(loops.addSliceButton.isEnabled)
        loops.addSliceButton.performClick(nil)
        await assertEventually("only the far edge") { self.loops.sliceMarks.map(\.time) == [8, 16, 24] }
        dragWave(from: 27, to: 30)
        try keyM()
        await assertEventually("not at the end trim") { self.loops.sliceMarks.map(\.time) == [8, 16, 24, 27] }
        XCTAssertEqual(seeks, [])
    }

    func testASectionIsClearedByAClickByAnotherCueOrByANewFileAndNeverCarriesOver() async throws {
        let ids = try await waveTones(2)
        await showWaveform(ids[0])
        dragWave(from: 8, to: 16)
        XCTAssertNotNil(try shadedSpan())
        clickWave(at: 20)
        XCTAssertNil(waveView.selection, "a click elsewhere clears it")
        XCTAssertNil(try shadedSpan())
        XCTAssertEqual(waveView.insertion ?? -1, 20, accuracy: 0.05, "and places the line")
        dragWave(from: 8, to: 16)
        await showWaveform(ids[1])
        XCTAssertNil(waveView.selection, "not on the other cue")
        XCTAssertNil(waveView.insertion)
        await showWaveform(ids[0])
        XCTAssertNil(waveView.selection, "gone when coming back")
        dragWave(from: 8, to: 16)
        let other = try XCTUnwrap(try tempFiles(["x.txt"]).first).deletingLastPathComponent()
            .appendingPathComponent("other.wav")
        try writeWAV(other, seconds: 20)
        _ = await store.setProperty(ids[0], .media(other.path))
        await assertEventually("the new file is shown") {
            try? await self.play(0.01)
            return self.store.mediaDurations[ids[0]]?.file.map { abs($0 - 20) < 0.01 } ?? false
        }
        XCTAssertNil(waveView.selection, "a new file clears it")
    }

    func testFileStillBeingReadTakesNoClickAndABrokenCueGetsOnlyTheLine() async throws {
        let id = try await waveTones(1, probed: false)[0]
        await showWaveform(id, drawn: false)
        XCTAssertNil(waveView.message, "the area stands empty while the file is read: no words")
        XCTAssertNil(waveView.peaks)
        XCTAssertFalse(waveView.isHidden, "the waveform area is there at once")
        clickWave(at: 0)
        dragWave(fromX: 40, through: [80, 120])
        XCTAssertNil(waveView.insertion, "a click does nothing")
        XCTAssertNil(waveView.selection, "nor a drag")
        XCTAssertEqual(seeks, [])

        await assertEventually("probed") {
            try? await self.play(0.01)
            return self.store.mediaDurations[id]?.file != nil
        }
        await waveformDrawn()
        guard case .success = await engine.request(.loseDevice()) else { return XCTFail("lose_device") }
        try await play(0.5)
        await assertEventually("broken: no device") { self.rowMark(id) == loc("cue.state.broken") }
        clickWave(at: 12)
        XCTAssertEqual(waveView.insertion ?? -1, 12, accuracy: 0.05, "the line goes there for the keys")
        try await play(0.5)
        XCTAssertEqual(seeks, [], "nothing is asked to load or sound")
        XCTAssertEqual(rowMark(id), loc("cue.state.broken"))
    }

    func testSeveralCuesHaveNoTimeLoopsTabAndShowModeTakesNoClick() async throws {
        let ids = try await waveTones(2)
        wc.cueList.selectAsUser(ids)
        await assertEventually { self.wc.inspector.selection == ids }
        XCTAssertNil(
            wc.inspector.tabView.tabViewItems.first { ($0.identifier as? String) == "timeLoops" }, "no Time & Loops")
        await showWaveform(ids[0])
        wc.setShowMode(true)
        XCTAssertFalse(wc.isVisible(.inspector), "Show Mode hides the inspector")
        waveView.mouseDown(with: waveMouse(.leftMouseDown, x: waveX(12)))
        waveView.mouseUp(with: waveMouse(.leftMouseUp, x: waveX(12)))
        waveView.keyDown(with: try key("I", code: 34, .shift, windowNumber: wc.window?.windowNumber ?? 0))
        XCTAssertNil(waveView.insertion)
        XCTAssertEqual(seeks, [])
        XCTAssertEqual(loops.startTime, 0)
        XCTAssertNil(rowMark(ids[0]), "nothing moved or loaded")
    }

    /// A press whose release is lost (Show Mode, a tab switch) moves nothing.
    func testAPressWhoseReleaseIsLostMovesNothing() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        pressWave(x: waveX(12))
        wc.inspector.endGestures()
        waveView.mouseUp(with: waveMouse(.leftMouseUp, x: waveX(12)))
        XCTAssertNil(waveView.insertion)
        XCTAssertEqual(seeks, [])
        XCTAssertNil(rowMark(id))
    }

    /// A cue whose file is missing never says it is being read: it says the file is missing, in a
    /// colour that reads on the waves' background in light and dark appearance, and a click there
    /// moves nothing.
    func testAMissingFileSaysSoAndNeverThatItIsBeingRead() async throws {
        let id = try await waveTones(1)[0]
        let set = await store.setProperty(id, .media("/nonexistent-\(UUID().uuidString)/gone.wav"))
        guard case .success = set else { return XCTFail("media: \(set)") }
        await assertEventually("broken: the file is missing") {
            try? await self.play(0.1)
            return self.rowMark(id) == loc("cue.state.broken")
        }
        await showWaveform(id, drawn: false)
        for _ in 0..<6 {
            XCTAssertEqual(waveView.message, loc("timeLoops.missing"))
            try await play(0.5)
        }
        XCTAssertNil(waveView.peaks)
        clickWave(at: 0.5)
        XCTAssertEqual(seeks, [], "nothing to load")
        for name in [NSAppearance.Name.aqua, .darkAqua] {
            try XCTUnwrap(NSAppearance(named: name)).performAsCurrentDrawingAppearance {
                guard let fg = WaveformView.messageColour.usingColorSpace(.sRGB),
                    let bg = WaveformView.waveBackground.usingColorSpace(.sRGB)
                else { return XCTFail("colours") }
                func luminance(_ c: NSColor) -> CGFloat {
                    0.2126 * c.redComponent + 0.7152 * c.greenComponent + 0.0722 * c.blueComponent
                }
                let ratio = (luminance(fg) + 0.05) / (luminance(bg) + 0.05)
                XCTAssertGreaterThan(ratio, 7, "the message reads on the waves in \(name.rawValue)")
            }
        }
    }

    /// With a section shown, the line where the cue is loaded stays drawn beside it.
    func testTheLoadedPositionStaysDrawnBesideASection() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        clickWave(at: 12)
        await seekRun(1)
        dragWave(from: 18, to: 26)
        XCTAssertNotNil(waveView.selection)
        XCTAssertEqual(waveView.insertion ?? -1, 12, accuracy: 0.05)
        XCTAssertTrue(try lineDrawn(at: waveX(12)), "the loaded position is still drawn")
        // The position line's own anti-aliased edge is bluish too: it is not the section's wash.
        let shaded = try XCTUnwrap(try shadedSpan(awayFrom: waveX(12)))
        XCTAssertEqual(shaded.lowerBound, waveX(18), accuracy: 1.5)
        await assertEventually("loaded") { self.rowMark(id) == loc("cue.state.loaded") }
    }

    /// A press held while another cue comes into the tab (not by a click in the list) sends that
    /// cue nothing when it is let go.
    func testAPressHeldWhileAnotherCueIsShownMovesNeitherCue() async throws {
        let ids = try await waveTones(2)
        await showWaveform(ids[0])
        pressWave(x: waveX(12))
        wc.inspector.setSelection([ids[1]])
        await assertEventually("the other cue is shown") { self.wc.inspector.selection == [ids[1]] }
        waveView.mouseUp(with: waveMouse(.leftMouseUp, x: waveX(12)))
        XCTAssertNil(waveView.insertion)
        try await play(0.2)
        XCTAssertEqual(seeks, [])
        XCTAssertNil(rowMark(ids[1]))
    }

    /// A cue looping until devamped, clicked past its end time: the loop goes on from its start
    /// (the click lands at the end of a pass), the cue never stops.
    func testALoopingCueClickedPastItsEndTimeLoopsOnFromItsStart() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await typeWaveTrims(start: nil, end: "20")
        loops.loopRadio.performClick(nil)
        await assertEventually("loops until devamped") { self.loops.playCount == 0 }
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(1.9)
        await playsAt(id, 2)
        clickWave(at: 25)
        XCTAssertEqual(waveView.insertion ?? -1, 25, accuracy: 0.05, "the line goes where clicked")
        await seekRun(1)
        try await play(0.5)
        await playsAt(id, 0.5, tolerance: 0.4)
        XCTAssertEqual(rowMark(id), runningMark, "still playing")
        try await play(1)
        await playsAt(id, 1.5, tolerance: 0.4)
        XCTAssertEqual(rowMark(id), runningMark)
    }

    /// With a section, the position line and the play line all shown, the position line is drawn
    /// bright and the section's edges faint, so the line is told apart by its look.
    func testThePositionLineStandsOutFromASectionsEdges() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        clickWave(at: 12)
        await seekRun(1)
        dragWave(from: 18, to: 26)
        XCTAssertGreaterThanOrEqual(
            WaveformView.positionLine.alphaComponent - WaveformView.sectionEdge.alphaComponent, 0.5)
        XCTAssertTrue(try lineDrawn(at: waveX(12)), "the position line is drawn bright")
        XCTAssertFalse(try lineDrawn(at: waveX(18)), "the section's edge is not")
        XCTAssertFalse(try lineDrawn(at: waveX(26)))
        _ = id
    }

    /// A slice marker added at the position line is drawn over it: its green line stays seen.
    func testASliceMarkerAtThePositionLineIsDrawnOverIt() async throws {
        await showWaveform(try await waveTones(1)[0])
        clickWave(at: 10)
        try keyM()
        await assertEventually("a marker at 10 s") { self.waveView.sliceMarks == [10] }
        XCTAssertEqual(waveView.insertion ?? -1, 10, accuracy: 0.001, "the line is still there")
        let green = try drawnColumns { $0.greenComponent > $0.redComponent + 0.2 && $0.greenComponent > 0.3 }
        XCTAssertTrue(green.contains { abs($0 - self.waveX(10)) <= 1 }, "the marker's green shows")
        XCTAssertFalse(try lineDrawn(at: waveX(10)), "not the position line over it")
    }

    /// A 20 s file sliced at 5 s, ending at 15 s, its last slice played three times (35 s in all),
    /// clicked past its end time while in its first slice: the times shown stay within the cue's
    /// length, elapsed and remaining adding up to it.
    func testAClickPastTheEndTimeOfACountedLastSliceKeepsTheTimesWithinTheCue() async throws {
        let id = try await waveTones(1, seconds: 20)[0]
        await showWaveform(id)
        await typeWaveTrims(start: nil, end: "15")
        clickWave(at: 5)
        try keyM()
        await assertEventually("a marker at 5 s") { self.waveView.sliceMarks == [5] }
        await typeSliceCount(1, "3")
        XCTAssertEqual(loops.playCount, 3)
        // Away from the start handle: loaded near the start.
        clickWave(at: 0.5)
        await seekRun(2)
        await assertEventually { self.store.engineHeads[self.list] == id }
        try await goFromWaveform(id)
        try await play(0.9)
        clickWave(at: 18)
        await seekRun(3)
        for _ in 0..<8 {
            try await play(0.5)
            let times = try XCTUnwrap(store.progress[id])
            let remaining = try XCTUnwrap(times.remaining, "a counted cue has an end")
            XCTAssertLessThanOrEqual(times.elapsed, 35.05, "never past the cue's length")
            XCTAssertEqual(times.elapsed + remaining, 35, accuracy: 0.1, "elapsed and remaining add up to it")
        }
        XCTAssertEqual(rowMark(id), runningMark)
    }
}

// MARK: Skipped and endless slices

/// A slice's play count of 0 skips it and a letter loops it without end, as the operator sets them
/// on the waveform in a workspace window on the real engine. What is checked is what the window
/// shows: the count drawn on the slice, the dark tint over a skipped one, the cue's time and state
/// in its row, the Warnings list, and where the play line is as the engine plays.
extension PlayheadFlowTests {
    /// A 30 s tone cut at 10 s and 20 s into three slices, each played once, shown in its tab.
    private func threeSlices() async throws -> ModelID {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        loops.onChange?(.addSlices([10, 20]))
        await assertEventually("two markers") { self.waveView.sliceMarks == [10, 20] }
        XCTAssertEqual(waveView.sliceCounts, [1, 1, 1])
        await assertEventually { self.store.engineHeads[self.list] == id }
        return id
    }

    /// How bright the top of the waves is drawn at file time `t` (0 black to 1 white).
    private func brightness(at t: Double) throws -> CGFloat {
        let rep = try renderView(waveView)
        let s = CGFloat(rep.pixelsWide) / waveView.bounds.width
        let c = try XCTUnwrap(
            rep.colorAt(x: Int(waveX(t) * s), y: Int((WaveformView.rulerHeight + 4) * s))?.usingColorSpace(.sRGB))
        return (c.redComponent + c.greenComponent + c.blueComponent) / 3
    }

    /// The reasons the Warnings list gives for `id`.
    private func warned(_ id: ModelID) -> [String] {
        WarningRows.make(store: store).filter { $0.cue == id }.map(\.detail)
    }

    func testACountOfZeroSkipsTheSlice() async throws {
        let id = try await threeSlices()
        XCTAssertEqual(cell(id, "duration"), CueTime.running(30))
        let plain = try brightness(at: 15)
        await typeSliceCount(1, "0")
        // Its count reads 0 and it is drawn darker than its neighbours, over its whole span.
        XCTAssertEqual(waveView.sliceCounts, [1, .skip, 1])
        XCTAssertEqual(SlicePlay.skip.label, "0")
        let dark = try XCTUnwrap(waveView.skippedRects().first)
        XCTAssertEqual(waveView.skippedRects().count, 1)
        XCTAssertEqual(dark.minX, waveX(10), accuracy: 0.5)
        XCTAssertEqual(dark.maxX, waveX(20), accuracy: 0.5)
        XCTAssertLessThan(try brightness(at: 15), plain - 0.02, "the skipped slice is darker than it was")
        XCTAssertLessThan(try brightness(at: 15), try brightness(at: 5) - 0.02, "and than the slice before it")
        XCTAssertEqual(try brightness(at: 25), try brightness(at: 5), accuracy: 0.01, "its neighbours are not")
        // The cue's time in the list is the first plus the third slice.
        await assertEventually("20 s in the list") { self.cell(id, "duration") == CueTime.running(20) }
        XCTAssertNil(rowMark(id), "idle, not broken")
        // Playing: the play line goes from the end of the first slice to the start of the third.
        try await goFromWaveform(id)
        try await play(9.4)
        await playsAt(id, 9.5)
        XCTAssertEqual(waveView.skippedRects(), [dark], "drawn the same while it plays")
        try await play(1)
        await playsAt(id, 20.5)
        let times = try XCTUnwrap(store.progress[id])
        XCTAssertEqual(times.elapsed, 10.5, accuracy: 0.3, "the skipped slice takes no time")
        XCTAssertEqual(times.remaining ?? -1, 9.5, accuracy: 0.3)
        // Paused: the same picture, the line standing in the third slice.
        try waveKey("p", code: 35)
        await assertEventually("paused") { self.rowMark(id) == loc("cue.state.paused") }
        try await play(0.5)
        await playsAt(id, 20.5, tolerance: 0.4)
        XCTAssertEqual(waveView.skippedRects(), [dark])
        XCTAssertEqual(waveView.sliceCounts, [1, .skip, 1])
        try waveKey("p", code: 35)
        try await play(9.8)
        await assertEventually("it ends after 20 s of sound") { self.rowMark(id) == nil }
    }

    func testALetterLoopsTheSliceWithoutEnd() async throws {
        let id = try await threeSlices()
        await typeSliceCount(0, "x")
        XCTAssertEqual(waveView.sliceCounts, [.endless, 1, 1])
        XCTAssertEqual(SlicePlay.endless.label, "\u{221E}", "the endless mark is drawn")
        XCTAssertEqual(waveView.skippedRects(), [], "a looping slice is not dark")
        // The list shows one pass, as for any cue that loops without end.
        await assertEventually("one pass in the list") { self.cell(id, "duration") == CueTime.running(30) }
        try await goFromWaveform(id)
        try await play(11.9)
        await playsAt(id, 2, tolerance: 0.4)
        try await play(10)
        await playsAt(id, 2, tolerance: 0.4)
        XCTAssertEqual(rowMark(id), runningMark, "it loops until devamped or stopped")
        XCTAssertNil(store.progress[id]?.remaining, "no end to count down to")
        _ = await store.transport(.hardStop(cue: id))
        try await play(0.2)
        await assertEventually("stopped") { self.rowMark(id) == nil }
        // A number again: it plays that many times.
        await showWaveform(id)
        await typeSliceCount(0, "2")
        XCTAssertEqual(waveView.sliceCounts, [2, 1, 1])
        await assertEventually("40 s in the list") { self.cell(id, "duration") == CueTime.running(40) }
        // Neither a number below 0 nor a sign is a count: refused, the slice as it was.
        await typeSliceCount(0, "-1")
        XCTAssertEqual(waveView.sliceCounts, [2, 1, 1])
        await typeSliceCount(0, "?")
        XCTAssertEqual(waveView.sliceCounts, [2, 1, 1])
    }

    func testTheFirstAndTheLastSliceCanBeSkipped() async throws {
        let id = try await threeSlices()
        await typeSliceCount(0, "0")
        await typeSliceCount(2, "0")
        XCTAssertEqual(waveView.sliceCounts, [.skip, 1, .skip])
        XCTAssertEqual(waveView.skippedRects().count, 2)
        await assertEventually("10 s in the list") { self.cell(id, "duration") == CueTime.running(10) }
        // GO starts at the second slice's start.
        try await goFromWaveform(id)
        try await play(0.4)
        await playsAt(id, 10.5)
        XCTAssertEqual(store.progress[id]?.elapsed ?? -1, 0.5, accuracy: 0.3)
        // And the cue ends at the last slice's start.
        try await play(9.0)
        await playsAt(id, 19.5, tolerance: 0.4)
        try await play(0.8)
        await assertEventually("ended where the last slice starts") { self.rowMark(id) == nil }
        XCTAssertNil(store.progress[id])
    }

    func testEverySliceZeroBreaksTheCue() async throws {
        let id = try await threeSlices()
        let next = try await waveTones(1)[0]
        await showWaveform(id)
        for i in 0..<3 { await typeSliceCount(i, "0") }
        XCTAssertEqual(waveView.sliceCounts, [.skip, .skip, .skip])
        await assertEventually("broken in the list") { self.rowMark(id) == loc("cue.state.broken") }
        XCTAssertEqual(warned(id), [loc("problem.nothing_plays")], "the Warnings list says no part of the file plays")
        // GO does not start it, and the playhead moves on as for any broken cue.
        await assertEventually { self.store.engineHeads[self.list] == id }
        let before = goes()
        try waveKey(" ", code: 49)
        await assertEventually("GO was sent") { self.goes() == before + 1 }
        try await play(0.5)
        XCTAssertEqual(rowMark(id), loc("cue.state.broken"), "it did not start")
        XCTAssertNil(store.progress[id])
        await assertEventually("the playhead moved on") { self.store.engineHeads[self.list] == next }
        // One count above 0 clears it.
        await showWaveform(id)
        await typeSliceCount(1, "1")
        await assertEventually("mended") { self.rowMark(id) == nil }
        XCTAssertEqual(warned(id), [])
        await assertEventually("10 s in the list") { self.cell(id, "duration") == CueTime.running(10) }
    }

    func testCountEditsApplyToTheCueWhileItPlays() async throws {
        let id = try await threeSlices()
        try await goFromWaveform(id)
        try await play(1.9)
        await playsAt(id, 2)
        let plain = try brightness(at: 15)
        // The count and the tint are the new ones at once, and the playing cue follows the edit.
        await typeSliceCount(1, "0")
        XCTAssertEqual(waveView.sliceCounts, [1, .skip, 1])
        XCTAssertEqual(waveView.skippedRects().count, 1)
        XCTAssertLessThan(try brightness(at: 15), plain - 0.02, "the tint is drawn while it plays")
        XCTAssertEqual(rowMark(id), runningMark)
        XCTAssertEqual(seeks, [], "the edit moved nothing")
        // 8 s more reach the end of the first slice; the dark one takes no time, so the last
        // slice is heard from 20 s: 10 s of play from 2 s put it at 22 s, 12 s of sound.
        try await play(10)
        await playsAt(id, 22, tolerance: 0.5)
        XCTAssertEqual(store.progress[id]?.elapsed ?? -1, 12, accuracy: 0.5, "the slice now dark was skipped")
        // Every count 0 while it sounds: still running, not broken, until it has stopped.
        await typeSliceCount(0, "0")
        await typeSliceCount(2, "0")
        XCTAssertEqual(waveView.sliceCounts, [.skip, .skip, .skip])
        XCTAssertEqual(waveView.skippedRects().count, 3)
        try await play(1)
        await playsAt(id, 23, tolerance: 0.5)
        XCTAssertEqual(rowMark(id), runningMark, "not broken while it sounds")
        _ = await store.transport(.hardStop(cue: id))
        try await play(0.2)
        await assertEventually("broken once stopped") { self.rowMark(id) == loc("cue.state.broken") }
        XCTAssertEqual(warned(id), [loc("problem.nothing_plays")])
        // The next start plays the new plan: only the last slice.
        await showWaveform(id)
        await typeSliceCount(2, "1")
        await assertEventually("mended") { self.rowMark(id) == nil }
        _ = await store.transport(.start(cue: id))
        try await play(0.5)
        await showWaveform(id)
        await playsAt(id, 20.5, tolerance: 0.4)
    }

    /// Undo of a count set to 0 puts back the count and the drawing; redo skips the slice again.
    func testUndoRestoresASkippedSlicesCountAndDrawing() async throws {
        let id = try await threeSlices()
        await typeSliceCount(0, "3")
        await typeSliceCount(0, "0")
        XCTAssertEqual(waveView.sliceCounts, [.skip, 1, 1])
        XCTAssertEqual(waveView.skippedRects().count, 1)
        await wc.editor.undo()
        await assertEventually("the count is back") { self.waveView.sliceCounts == [3, 1, 1] }
        XCTAssertEqual(waveView.skippedRects(), [])
        await assertEventually("50 s in the list") { self.cell(id, "duration") == CueTime.running(50) }
        await wc.editor.redo()
        await assertEventually("skipped again") { self.waveView.sliceCounts == [.skip, 1, 1] }
        XCTAssertEqual(waveView.skippedRects().count, 1)
    }

    func testAClickInsideASkippedSliceLoadsToTheStartOfTheNextSliceThatPlays() async throws {
        let id = try await threeSlices()
        await typeSliceCount(1, "0")
        clickWave(at: 14)
        XCTAssertEqual(waveView.insertion ?? -1, 14, accuracy: 0.05, "the line goes where clicked")
        await seekRun(1)
        await assertEventually("the row shows the cue loaded") { self.rowMark(id) == loc("cue.state.loaded") }
        try await goFromWaveform(id)
        try await play(0.4)
        await playsAt(id, 20.5)
        XCTAssertEqual(store.progress[id]?.elapsed ?? -1, 10.5, accuracy: 0.3, "the first slice counts as played")
        // Playing in the first slice, a click in the dark slice jumps to the third: it is never heard.
        clickWave(at: 2)
        await seekRun(2)
        try await play(1)
        await playsAt(id, 3, tolerance: 0.4)
        clickWave(at: 17)
        await seekRun(3)
        try await play(1)
        await playsAt(id, 21, tolerance: 0.4)
        XCTAssertEqual(rowMark(id), runningMark)
    }
}

/// The play count and infinite loop of the tab (AUD-12, AUD-14, VID-07), on the real engine in a workspace
/// window: what the cue list and the tab show as the cue plays.
extension PlayheadFlowTests {
    /// What the operator does in the count field: types `text` and ends the edit.
    private func typeCount(_ text: String) async {
        loops.countField.stringValue = text
        loops.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: loops.countField))
        await assertEventually("the count is taken") { self.wc.inspector.pendingKinds.isEmpty }
    }

    private func chooseLoop(_ infinite: Bool) async {
        let radio = infinite ? loops.loopRadio : loops.playRadio
        radio.state = .on
        _ = radio.target?.perform(radio.action, with: radio)
        await assertEventually("the choice is taken") { self.wc.inspector.pendingKinds.isEmpty }
    }

    private func countStored(_ id: ModelID) -> Double? {
        store.model?.cue(id)?.raw["kind"]?["last_slice_play_count"]?.doubleValue
    }

    private func devampCue(_ target: ModelID, mode: String, id: ModelID) async throws {
        var devamp = try XCTUnwrap(NewCueKind.devamp.cueJSON(id: id, patch: nil))
        var kind = try XCTUnwrap(devamp["kind"])
        kind.set("target", .string(target.raw))
        kind.set("devamp_mode", .string(mode))
        devamp.set("kind", kind)
        let added = await store.send(command: .addCue(devamp, list: list, parent: nil, index: wc.cueList.roots.count))
        guard case .success = added else { return XCTFail("\(added)") }
    }

    /// Flow: 3 in the count field makes the duration three times the length (a trim: of the trimmed length),
    /// one Undo gives back 1 and the old duration, and GO plays the file three times and ends by itself.
    func testACountOfThreePlaysThreeTimesAndEndsByItself() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        XCTAssertEqual(cell(id, "duration"), CueTime.running(30))
        await typeCount("3")
        XCTAssertEqual(loops.countField.stringValue, "3")
        await assertEventually("90 s in the list") { self.cell(id, "duration") == CueTime.running(90) }
        try await goFromWaveform(id)
        try await play(29)
        await playsAt(id, 29, tolerance: 0.5)
        try await play(2)
        await playsAt(id, 1, tolerance: 0.5)  // the second pass
        try await play(58)
        XCTAssertEqual(rowMark(id), runningMark, "still in the third pass")
        try await play(2.5)
        await assertEventually("it ended by itself") { self.store.cueStates[id]?.state == .idle }
        await wc.editor.undo()
        await assertEventually("one Undo gives back 1") { self.loops.countField.stringValue == "1" }
        await assertEventually("and 30 s") { self.cell(id, "duration") == CueTime.running(30) }
        // A trim: three times the trimmed length.
        loops.onChange?(.end(20))
        await assertEventually("20 s trimmed") { self.cell(id, "duration") == CueTime.running(20) }
        await typeCount("3")
        await assertEventually("60 s") { self.cell(id, "duration") == CueTime.running(60) }
    }

    /// Flow: the infinite choice greys the count, keeps its number, GO loops it until stopped; the first choice
    /// brings the count and the duration back.
    func testTheInfiniteChoiceLoopsUntilStoppedAndTheFirstChoiceRestoresTheCount() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await typeCount("3")
        await chooseLoop(true)
        XCTAssertEqual(loops.loopRadio.state, .on)
        XCTAssertEqual(loops.playRadio.state, .off)
        XCTAssertFalse(loops.countField.isEnabled)
        XCTAssertEqual(loops.countField.stringValue, "3", "kept, greyed")
        XCTAssertEqual(countStored(id), 0)
        try await goFromWaveform(id)
        try await play(100)
        XCTAssertEqual(rowMark(id), runningMark, "still looping after more than three passes")
        XCTAssertEqual(store.cueStates[id]?.state, .running)
        XCTAssertGreaterThan(store.progress[id]?.elapsed ?? 0, 99, "the elapsed time keeps counting")
        _ = await store.transport(.stop(cue: id, fadeOut: nil))
        try await play(2)
        await assertEventually("stopped") { self.store.cueStates[id]?.state == .idle }
        await chooseLoop(false)
        XCTAssertEqual(loops.countField.stringValue, "3")
        XCTAssertTrue(loops.countField.isEnabled)
        await assertEventually("90 s again") { self.cell(id, "duration") == CueTime.running(90) }
    }

    /// Flow: edited while it plays, a count of 5 is heard from the pass under way, the infinite choice goes on
    /// looping, and a count lower than the passes played ends the cue at the end of the pass under way.
    func testEditingTheCountWhileItPlaysIsHeardFromThePassUnderWay() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await typeCount("3")
        try await goFromWaveform(id)
        try await play(40)  // second pass
        await typeCount("5")
        XCTAssertEqual(loops.countField.stringValue, "5")
        try await play(105)  // 145 s in: fifth pass
        XCTAssertEqual(store.cueStates[id]?.state, .running, "five passes in all, no early end")
        try await play(10)
        await assertEventually("ended after five") { self.store.cueStates[id]?.state == .idle }
        // Infinite: the pass under way flows into endless looping.
        _ = await store.transport(.start(cue: id))
        try await play(70)
        await chooseLoop(true)
        try await play(100)
        XCTAssertEqual(store.cueStates[id]?.state, .running)
        // Back to a count lower than the passes already played: the cue ends at the end of this pass.
        await typeCount("2")
        try await play(1)
        XCTAssertEqual(store.cueStates[id]?.state, .running, "the pass under way is played out")
        try await play(30)
        await assertEventually("ended at the end of the pass") { self.store.cueStates[id]?.state == .idle }
    }

    /// Flow: a Devamp of an infinite loop leaves it at the end of the pass; with a finite count it ends the
    /// cue at the end of the pass under way.
    func testADevampLeavesAnInfiniteLoopAndEndsAFiniteCountAtTheEndOfThePass() async throws {
        let id = try await waveTones(1)[0]
        let devamp: ModelID = "00000000-0000-0000-0000-0000000000d2"
        try await devampCue(id, mode: "looping_cue", id: devamp)
        await showWaveform(id)
        await chooseLoop(true)
        _ = await store.transport(.start(cue: id))
        try await play(40)
        _ = await store.transport(.start(cue: devamp))
        try await play(15)
        XCTAssertEqual(store.cueStates[id]?.state, .running, "plays the pass out")
        try await play(10)
        await assertEventually("finished at the end of the pass") { self.store.cueStates[id]?.state == .idle }
        await showWaveform(id)
        await typeCount("4")
        _ = await store.transport(.start(cue: id))
        try await play(40)
        _ = await store.transport(.start(cue: devamp))
        try await play(15)
        XCTAssertEqual(store.cueStates[id]?.state, .running, "the pass under way is played out")
        try await play(10)
        await assertEventually("a finite count ends at the pass") { self.store.cueStates[id]?.state == .idle }
    }

    /// Flow: with slice markers the choices and the count are replaced by the note; deleting the last marker
    /// brings back the choices with the cue's state.
    func testSlicesReplaceTheChoicesAndDeletingTheLastMarkerBringsThemBack() async throws {
        let id = try await waveTones(1)[0]
        await showWaveform(id)
        await typeCount("3")
        loops.onChange?(.addSlice(10))
        await assertEventually("a marker") { self.waveView.sliceMarks == [10] }
        await assertEventually("the note replaces the choices") { !self.loops.slicesNote.isHidden }
        XCTAssertTrue(loops.playRadio.superview?.isHidden == true)
        XCTAssertTrue(loops.loopRadio.superview?.isHidden == true)
        XCTAssertEqual(waveView.sliceCounts.last, 3, "the last slice has the cue's count")
        loops.onChange?(.removeSlice(10))
        await assertEventually("choices back") { self.loops.slicesNote.isHidden }
        XCTAssertFalse(loops.playRadio.superview?.isHidden ?? true)
        XCTAssertEqual(loops.countField.stringValue, "3")
        XCTAssertEqual(loops.playRadio.state, .on)
    }

    /// Flow: Show Mode turns the tab off, the cue plays its stored count; several cues of both kinds show a
    /// mixed count, and a count typed sets it on all of them as one Undo step.
    func testShowModeLocksTheCountAndSeveralCuesShowMixedAndSetThemAllInOneUndo() async throws {
        let ids = try await waveTones(2)
        let video: ModelID = "00000000-0000-0000-0000-0000000000e1"
        var cue = try XCTUnwrap(NewCueKind.video.cueJSON(id: video, patch: nil))
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("last_slice_play_count", .int(2))
        cue.set("kind", kind)
        _ = await store.send(command: .addCue(cue, list: list, parent: nil, index: wc.cueList.roots.count))
        await showWaveform(ids[0])
        await typeCount("3")
        let batch = ids + [video]
        wc.cueList.selectAsUser(batch)
        await assertEventually { self.wc.inspector.selection == batch }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timeLoopsBatch")
        let b = wc.inspector.batchLoops
        XCTAssertEqual(b.countField.stringValue, "", "mixed")
        XCTAssertEqual(b.countField.placeholderString, loc("inspector.mixed"))
        XCTAssertEqual(b.playRadio.state, .on, "all play a fixed number of times, the counts differ")
        XCTAssertEqual(b.loopRadio.state, .off)
        b.countField.stringValue = "4"
        b.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: b.countField))
        await assertEventually("all three") { batch.allSatisfy { self.countStored($0) == 4 } }
        XCTAssertEqual(b.playRadio.state, .on)
        // A refusal changes none.
        b.countField.stringValue = "0"
        b.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: b.countField))
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("timeLoops.invalid.count"))
        XCTAssertEqual(b.countField.stringValue, "4")
        await wc.editor.undo()
        await assertEventually("one Undo steps all back") {
            self.countStored(ids[0]) == 3 && self.countStored(video) == 2
        }
        XCTAssertEqual(countStored(ids[1]), 1)
        // Infinite for all.
        b.loopRadio.state = .on
        _ = b.loopRadio.target?.perform(b.loopRadio.action, with: b.loopRadio)
        await assertEventually("infinite on all") { batch.allSatisfy { self.countStored($0) == 0 } }
        XCTAssertEqual(b.loopRadio.state, .on)
        XCTAssertFalse(b.countField.isEnabled)
        // Show Mode: the tab cannot be edited, the cue plays its stored count.
        await showWaveform(ids[0])
        await chooseLoop(false)
        await typeCount("2")
        wc.setShowMode(true)
        await assertEventually { self.wc.inspector.isLocked }
        XCTAssertFalse(loops.countField.isEnabled)
        XCTAssertFalse(loops.playRadio.isEnabled)
        XCTAssertFalse(loops.loopRadio.isEnabled)
        XCTAssertFalse(b.playRadio.isEnabled)
        _ = await store.transport(.start(cue: ids[0]))
        try await play(40)
        XCTAssertEqual(store.cueStates[ids[0]]?.state, .running, "second pass of two")
        try await play(25)
        await assertEventually("ended after its two passes") { self.store.cueStates[ids[0]]?.state == .idle }
    }

    private func batchEdit(_ b: BatchPlayControls, _ text: String) {
        b.countField.stringValue = text
        b.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: b.countField))
    }

    private func batchChoose(_ b: BatchPlayControls, infinite: Bool) {
        let radio = infinite ? b.loopRadio : b.playRadio
        radio.state = .on
        _ = radio.target?.perform(radio.action, with: radio)
    }

    private func selectSeveral(_ ids: [ModelID]) async {
        wc.cueList.selectAsUser(ids)
        await assertEventually { self.wc.inspector.selection == ids }
    }

    /// Flow: on Time & Loops with one cue, adding a second to the selection keeps the tab (the one several
    /// cues share), and going back to one cue keeps it too.
    func testTimeAndLoopsStaysShownGoingFromOneCueToSeveralAndBack() async throws {
        let ids = try await waveTones(2)
        await showWaveform(ids[0])
        await selectSeveral(ids)
        XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, "timeLoopsBatch")
        wc.cueList.selectAsUser([ids[1]])
        await assertEventually { self.wc.inspector.selection == [ids[1]] }
        XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, "timeLoops")
    }

    /// Flow: X and Y given a count of 7 together, then C and D set infinite: Play on C and D gives each its own
    /// last count (1), not the 7.
    func testPlayOnSeveralInfiniteCuesGivesEachItsOwnLastCount() async throws {
        let ids = try await waveTones(4)
        await showWaveform(ids[0])
        await selectSeveral([ids[0], ids[1]])
        let b = wc.inspector.batchLoops
        batchEdit(b, "7")
        await assertEventually("seven") { self.countStored(ids[0]) == 7 && self.countStored(ids[1]) == 7 }
        await selectSeveral([ids[2], ids[3]])
        batchChoose(b, infinite: true)
        await assertEventually("infinite") { self.countStored(ids[2]) == 0 && self.countStored(ids[3]) == 0 }
        batchChoose(b, infinite: false)
        await assertEventually("each its own") { self.countStored(ids[2]) == 1 && self.countStored(ids[3]) == 1 }
        XCTAssertEqual(b.playRadio.state, .on)
        XCTAssertEqual(countStored(ids[0]), 7)
    }

    /// Flow: A plays 3 times and B loops forever; Play on both leaves A at 3 and gives B its own count; the
    /// two then differ, and the choice shown is Play with a mixed count.
    func testPlayOnSeveralCuesLeavesACueThatAlreadyHasACountAlone() async throws {
        let ids = try await waveTones(2)
        await showWaveform(ids[0])
        await typeCount("3")
        await showWaveform(ids[1])
        await chooseLoop(true)
        await selectSeveral(ids)
        let b = wc.inspector.batchLoops
        XCTAssertEqual(b.playRadio.state, .off, "some play, some loop forever: neither choice")
        XCTAssertEqual(b.loopRadio.state, .off)
        XCTAssertEqual(b.countField.placeholderString, loc("inspector.mixed"))
        batchChoose(b, infinite: false)
        await assertEventually("B has a count") { self.countStored(ids[1]) == 1 }
        XCTAssertEqual(countStored(ids[0]), 3, "A kept its count")
        XCTAssertEqual(b.playRadio.state, .on, "all play now, with different counts")
        XCTAssertEqual(b.countField.stringValue, "")
        XCTAssertEqual(b.countField.placeholderString, loc("inspector.mixed"))
    }

    /// Flow: Return in the count field of several cues gives the field up, and an Undo right after goes to
    /// the cues and restores all of them in one step.
    func testReturnInTheSeveralCueCountFieldGivesItUpAndUndoRestoresAllCues() async throws {
        let ids = try await waveTones(2)
        await showWaveform(ids[0])
        await selectSeveral(ids)
        let b = wc.inspector.batchLoops
        let window = try XCTUnwrap(wc.window)
        window.makeFirstResponder(b.countField)
        b.countField.stringValue = "5"
        let editor = try XCTUnwrap(b.countField.currentEditor() as? NSTextView)
        XCTAssertTrue(
            b.control(b.countField, textView: editor, doCommandBy: #selector(NSResponder.insertNewline(_:))))
        XCTAssertNil(b.countField.currentEditor(), "the field is given up")
        await assertEventually("both at five") { ids.allSatisfy { self.countStored($0) == 5 } }
        await wc.editor.undo()
        await assertEventually("one Undo restores both") { ids.allSatisfy { self.countStored($0) == 1 } }
    }

    /// A click into the empty mixed field and away types nothing: no refusal line, no change.
    func testLeavingTheMixedCountFieldUntouchedShowsNoRefusal() async throws {
        let ids = try await waveTones(2)
        await showWaveform(ids[0])
        await typeCount("3")
        await selectSeveral(ids)
        let b = wc.inspector.batchLoops
        XCTAssertEqual(b.countField.stringValue, "")
        batchEdit(b, "")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, "")
        XCTAssertEqual(countStored(ids[0]), 3)
    }

    /// Flow: an infinite loop's Duration cell counts the time gone through the passes, not the pass under way.
    func testTheDurationCellOfAnInfiniteLoopKeepsCountingThroughPasses() async throws {
        let id = try await waveTones(1, seconds: 10)[0]
        await showWaveform(id)
        await chooseLoop(true)
        try await goFromWaveform(id)
        try await play(25)
        XCTAssertEqual(store.cueStates[id]?.state, .running)
        let text = cell(id, "duration") ?? ""
        let shown = try XCTUnwrap(CueTime.parse(text), "the cell: \(text)")
        XCTAssertEqual(shown, 25, accuracy: 1.5, "gone through two and a half passes, not 5 s into the third")
    }
}
