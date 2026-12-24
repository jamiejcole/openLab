// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The Levels tab (Audio cue) and the Fade tab (Fade cue) against the fake engine, which applies
/// `kind` edits, sends the `model_changed`, and merges edits that share a `coalesce` key.
/// Every number as a double: the wire's `-6` and `-6.0` are one value, but `JSONValue` keeps them apart.
func normalised(_ v: JSONValue?) -> JSONValue? {
    switch v {
    case .int(let i)?: return .double(Double(i))
    case .uint(let i)?: return .double(Double(i))
    case .array(let a)?: return .array(a.compactMap { normalised($0) })
    case .object(let o)?: return .object(o.compactMapValues { normalised($0) })
    default: return v
    }
}

@MainActor
final class InspectorLevelsTests: XCTestCase {
    static let intro = TestSnapshots.intro
    static let fade = TestSnapshots.fade

    /// The demo show on the real engine, the wire recorded (nil for the engine-free tests).
    private var rig: Rig!
    private var store: WorkspaceStore!
    private var vc: InspectorViewController!
    private var window: NSWindow!

    /// What only reads the model or the controls needs no engine (and runs in engine-free runs).
    private static let engineFree = [
        "testLevelsTabIsForAudioCuesAndFadeTabForFadeCues", "testMatrixShowsTheCueRouting", "testMatrixHitTesting",
        "testFadeTabShowsTheFadeSettings", "testSixtyFourOutputMatrixStaysResponsive",
        "testADragDoesNotEditARowTheMatrixNoLongerHas", "testLongOutputNamesAreCutInTheMiddleAndStayApart",
        "testACueOnADeletedPatchShowsTheDeletedPatchChosen",
    ]

    override func setUp() async throws {
        // A host that is the active app (after another suite) reports a window not yet ordered
        // front as covered when a meter joins it, and its on-screen windows as covered: the
        // meters these tests show are made with the check that believes the window.
        let shipped = MeterView.defaultWindowIsCovered
        MeterView.defaultWindowIsCovered = { _, _ in false }
        addTeardownBlock { @MainActor in MeterView.defaultWindowIsCovered = shipped }
        if Self.engineFree.contains(where: { name.contains($0) }) {
            store = try Rig.offline(TestSnapshots.show()).store
        } else {
            rig = try await Rig.open()
            store = rig.store
        }
        vc = InspectorViewController(store: store)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = vc.view
    }

    override func tearDown() async throws {
        window?.close()
        rig?.client.stop()
        (window, vc, rig, store) = (nil, nil, nil, nil)
    }

    private var sent: [(command: JSONValue, coalesce: String?)] {
        rig.wire.sent.compactMap {
            if case .command(_, let c, let key) = $0 {
                return (JSONValue.parse((try? c.json.text()) ?? "") ?? .null, key)
            }
            return nil
        }
    }

    private func kindOf(_ command: JSONValue?) -> JSONValue? {
        guard command?["type"]?.stringValue == "set_cue_property",
            command?["property"]?["type"]?.stringValue == "kind_fields"
        else { return nil }
        return normalised(command?["property"]?["value"])
    }

    private var lastKind: JSONValue? { kindOf(sent.last?.command) }
    private var lastKindFields: [String: JSONValue]? { lastKind?.objectValue }

    private func modelKind(_ id: ModelID) -> JSONValue? { normalised(store.model?.cue(id)?.raw["kind"]) }

    private func tabs() -> [String] { vc.tabView.tabViewItems.compactMap { $0.identifier as? String } }

    private func endEditing(_ field: NSTextField, _ owner: NSTextFieldDelegate) {
        owner.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: field))
        owner.controlTextDidEndEditing?(Notification(name: NSControl.textDidEndEditingNotification, object: field))
    }

    private func type(_ panel: LevelsPanel, _ text: String) {
        panel.levelField.stringValue = text
        endEditing(panel.levelField, panel)
    }

    private func fire(_ control: NSControl) { _ = control.target?.perform(control.action, with: control) }

    private func drag(_ panel: LevelsPanel, to values: [Double]) {
        panel.beginGesture()
        for v in values {
            panel.fader.doubleValue = v
            fire(panel.fader)
        }
        panel.endGesture()
    }

    // MARK: Tabs

    func testLevelsTabIsForAudioCuesAndFadeTabForFadeCues() {
        vc.setSelection([Self.intro])
        XCTAssertEqual(tabs(), ["basics", "triggers", "io", "timeLoops", "levels", "trim", "audioFx"])
        vc.setSelection([Self.fade])
        XCTAssertEqual(tabs(), ["basics", "triggers", "curve", "fadeLevels", "fadeAudioFx"], "aimed at an Audio cue")
        vc.setSelection([TestSnapshots.group])
        XCTAssertEqual(tabs(), ["basics", "triggers", "mode"])
    }

    /// D6: a cue whose patch was deleted shows it on the I/O tab: the pop-up's last item says the
    /// patch was deleted and is chosen, not a blank pop-up, and there is no patch to edit.
    func testACueOnADeletedPatchShowsTheDeletedPatchChosen() throws {
        var cue = try XCTUnwrap(store.model?.cue(Self.intro)).raw
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("patch", .string("00000000-0000-0000-0000-0000000000ee"))
        cue.set("kind", kind)
        let upsert = try CueListHarness.upsertJSON(cue, index: 0)
        XCTAssertEqual(
            store.receive(
                try ServerMessage.decode(
                    #"{"type":"model_changed","revision":\#(store.revision + 1),"upserts":[\#(upsert)],"deletes":[]}"#)),
            .applied)
        vc.setSelection([Self.intro])
        XCTAssertEqual(vc.outputPatchPopup.titleOfSelectedItem, loc("inspector.io.patchGone"))
        XCTAssertEqual(vc.outputPatchPopup.itemArray.last?.title, loc("inspector.io.patchGone"))
        XCTAssertFalse(vc.editPatchButton.isEnabled)
    }

    func testMatrixShowsTheCueRouting() {
        vc.setSelection([Self.intro])
        XCTAssertEqual(vc.audioLevels.matrix.outputCount, 2)
        XCTAssertEqual(vc.audioLevels.matrix.inputs, InspectorViewController.defaultInputs)
        XCTAssertEqual(vc.audioLevels.levelField.stringValue, "0.0", "the master is selected")
        XCTAssertEqual(vc.audioLevels.selection, .master)
    }

    // MARK: Matrix rows follow the file (AUD-06)

    /// Replaces the setUp rig with the demo show opened after `edit`, which can rewrite its files.
    private func reopen(on engine: TestEngine? = nil, _ edit: @escaping (URL) throws -> Void) async throws {
        rig.client.stop()
        rig = try await Rig.open("Demo", on: engine, edit: edit)
        store = rig.store
        vc = InspectorViewController(store: store)
        window.contentView = vc.view
    }

    /// Selects the cue and brings its levels tab on screen (a tab that is not shown draws nothing and
    /// has no field editor).
    private func showCue(_ id: ModelID) {
        vc.setSelection([id])
        let tab = store.model?.cue(id)?.kindType == "fade" ? "fadeLevels" : "levels"
        vc.tabView.selectTabViewItem(withIdentifier: tab)
        vc.view.layoutSubtreeIfNeeded()
    }

    private func media(_ show: URL, _ name: String) -> URL { show.appendingPathComponent("media/\(name)") }

    /// Draws the matrix into a bitmap and checks the cell of each file-channel row is painted.
    /// Reads what is on screen, not what the view believes.
    private func renderedInputRows(_ m: LevelMatrixView) throws -> Int {
        let scale: CGFloat = 1
        let rep = try XCTUnwrap(
            NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: Int(m.bounds.width), pixelsHigh: Int(m.bounds.height),
                bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                bytesPerRow: 0, bitsPerPixel: 0))
        let context = try XCTUnwrap(NSGraphicsContext(bitmapImageRep: rep))
        context.cgContext.setFillColor(NSColor(white: 0.5, alpha: 1).cgColor)
        context.cgContext.fill(CGRect(x: 0, y: 0, width: rep.pixelsWide, height: rep.pixelsHigh))
        context.cgContext.scaleBy(x: scale, y: scale)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        m.draw(m.bounds)  // a view in a window that is not on screen cannot display itself
        NSGraphicsContext.restoreGraphicsState()
        // The bitmap is not flipped, the view is: view y counts from the top, pixel rows from the top
        // of the drawn image, which is the view's bottom.
        func isDrawn(_ slot: LevelSet.Slot) -> Bool {
            let r = m.rect(of: slot)
            let (x, y) = (Int(r.minX) + 6, rep.pixelsHigh - 1 - Int(r.minY + 6))
            guard x >= 0, y >= 0, x < rep.pixelsWide, y < rep.pixelsHigh,
                let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB)
            else { return false }
            return abs(c.redComponent + c.greenComponent + c.blueComponent - 1.5) > 0.03  // not the grey behind it
        }
        var rows = 0
        while rows <= LevelSet.maxInputs, isDrawn(.cross(input: rows, output: 0)) { rows += 1 }
        return rows
    }

    /// The rows the matrix shows: drawn, and as tall as that many rows (the frame is what scrolls).
    private func assertRows(
        _ n: Int, _ m: LevelMatrixView, file: StaticString = #filePath, line: UInt = #line
    ) throws {
        XCTAssertEqual(try renderedInputRows(m), n, "rows drawn", file: file, line: line)
        // The captions over the crosspoint section take a band only when there are rows under them.
        let captions = n > 0 ? LevelMatrixView.captionGap + LevelMatrixView.captionH : 0
        XCTAssertEqual(
            m.frame.height, LevelMatrixView.headerH + captions + LevelMatrixView.cellH * CGFloat(n + 1), "frame",
            file: file, line: line)
    }

    private func relink(_ cue: ModelID, to path: String) async throws {
        guard case .success = await store.send(command: .setProperty(cue, .media(path))) else {
            return XCTFail("the relink was refused")
        }
    }

    func testAMultiChannelFileGivesTheMatrixOneRowPerChannel() async throws {
        try await reopen { try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6) }
        showCue(Self.intro)
        await assertEventually { self.vc.audioLevels.matrix.inputs == 6 }
        try assertRows(6, vc.audioLevels.matrix)
        XCTAssertEqual(vc.audioLevels.matrix.outputCount, 2, "the columns still come from the cue's outputs")
    }

    /// A patch mapped to a device that is unplugged before the engine could open it: the device stays
    /// "opening" in the engine's status, so only its dropping off the device list tells the I/O tab.
    func testAPatchWhoseDeviceGoesBeforeItOpensReadsNotConnected() async throws {
        let own = try await TestEngine.start()
        defer { own.stop() }
        try await reopen(on: own) { try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 1) }
        showCue(Self.intro)
        vc.tabView.selectTabViewItem(withIdentifier: "io")
        let io = vc.videoIO
        await assertEventually { !io.outputFormatLabel.stringValue.isEmpty }
        let patch = try XCTUnwrap(store.model?.patches.first?.id)
        let engine = rig.testEngine
        guard case .success = await engine.request(.restoreDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("plug in")
        }
        try await rig.advance(1)
        // Unplugged before the mapping: the engine still lists it until its next list read, so it
        // tries to open it, and that open fails.
        guard case .success = await engine.request(.loseDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("unplug")
        }
        let second = PatchMapping(device: TestEngine.deviceNames[1], channels: [0, 1])
        guard case .success = await store.setPatchMapping(patch, second) else { return XCTFail("map") }
        await assertEventually {
            try? await self.rig.advance(1)
            return io.outputFormatLabel.stringValue == loc("inspector.io.outputFormatNotConnected")
        }
    }

    /// An Audio cue's I/O tab shows its file with Choose and the format the engine's probe read
    /// (the Video cue's rows), above the output patch; a file that is not there says it is not read.
    func testAnAudioCuesIOTabShowsItsFileAndTheFilesFormat() async throws {
        // An engine of its own: it plugs in, maps and unplugs a device, which the class's shared
        // engine would carry into the next test.
        let own = try await TestEngine.start()
        defer { own.stop() }
        try await reopen(on: own) { try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 1) }
        showCue(Self.intro)
        vc.tabView.selectTabViewItem(withIdentifier: "io")
        await assertEventually { self.store.mediaDurations[Self.intro]?.audioFile != nil }
        let io = vc.videoIO
        let format = try XCTUnwrap(store.mediaDurations[Self.intro]?.audioFile)
        XCTAssertEqual(format.codec, "pcm")
        XCTAssertEqual(format.channels, 1)
        await assertEventually { io.soundLabel.stringValue.hasPrefix("PCM, 1 channel, ") }
        // The file is the Basics tab's folder-and-file path control, not a raw path.
        XCTAssertFalse(io.filePath.isHidden)
        XCTAssertEqual(io.filePath.url, vc.targetPath.url, "the same file as the Basics tab draws")
        XCTAssertEqual(io.filePath.pathItems.last?.title, "a.wav")
        XCTAssertEqual(io.soundTitle.stringValue, loc("inspector.io.fileFormat"))
        XCTAssertFalse(io.soundLabel.isHidden)
        XCTAssertTrue(io.trackPopup.isHidden)
        XCTAssertTrue(io.revealButton.isEnabled)
        XCTAssertTrue(io.clearButton.isEnabled)
        XCTAssertEqual(io.videoRows.map(\.isHidden), [true, true], "no picture format or stage")
        XCTAssertEqual(io.patchRow?.isHidden, false)
        XCTAssertEqual(io.outputFormatRow?.isHidden, io.outputFormatLabel.stringValue.isEmpty)
        // The line comes from the engine: the patch's device as the engine reads it, not an empty row.
        await assertEventually { !io.outputFormatLabel.stringValue.isEmpty && io.outputFormatRow?.isHidden == false }
        XCTAssertNotEqual(io.outputFormatLabel.stringValue, loc("inspector.io.outputFormatNotConnected"))
        XCTAssertNotEqual(io.outputFormatLabel.stringValue, loc("inspector.io.outputFormatNoDevice"))
        // A patch mapped again here is read again (the engine sends nothing for a mapping change).
        let patch = try XCTUnwrap(store.model?.patches.first?.id)
        let shown = io.outputFormatLabel.stringValue
        // The patch moved to a second device that is then unplugged: the line says so.
        let engine = rig.testEngine
        guard case .success = await engine.request(.restoreDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("plug in")
        }
        try await rig.advance(1)
        let before = store.patchMappingRevision
        let second = PatchMapping(device: TestEngine.deviceNames[1], channels: [0, 1])
        guard case .success = await store.setPatchMapping(patch, second) else { return XCTFail("map") }
        XCTAssertEqual(store.patchMappingRevision, before + 1)
        guard case .success = await engine.request(.loseDevice(device: TestEngine.deviceIDs[1])) else {
            return XCTFail("unplug")
        }
        await assertEventually {
            try? await self.rig.advance(1)
            return io.outputFormatLabel.stringValue == loc("inspector.io.outputFormatNotConnected")
        }
        // Back on the first device: no device comes or goes, so only the mapping change can redraw it.
        let first = PatchMapping(device: TestEngine.deviceNames[0], channels: [0, 1])
        guard case .success = await store.setPatchMapping(patch, first) else { return XCTFail("map back") }
        await assertEventually {
            try? await self.rig.advance(1)
            let line = io.outputFormatLabel.stringValue
            return line.hasPrefix(shown.components(separatedBy: ",")[0])
                && line != loc("inspector.io.outputFormatNotConnected")
        }
        XCTAssertFalse(io.divider.isHidden)
        vc.view.layoutSubtreeIfNeeded()
        func frame(_ v: NSView) -> NSRect { v.convert(v.bounds, to: nil) }
        // Window coordinates run up: the file, its format, the rule, the patch, its format, top to bottom.
        let order = [io.filePath, io.soundLabel, io.divider, vc.outputPatchPopup, io.outputFormatLabel].map {
            frame($0).maxY
        }
        XCTAssertEqual(order, order.sorted(by: >), "file, format, divider, patch, output format")
        XCTAssertEqual(
            frame(io.divider).width, frame(vc.tabView).width, accuracy: 2, "the divider spans the tab")
        XCTAssertGreaterThan(frame(io.filePath).width, 100, "the path takes the tab's width")
        // The patch pop-up runs across the tab up to Edit, which sits at the right edge, as the file row does.
        let tab = frame(vc.tabView)
        XCTAssertEqual(
            frame(vc.outputPatchPopup).maxX, frame(vc.editPatchButton).minX - 8, accuracy: 3, "pop-up up to Edit")
        XCTAssertEqual(frame(vc.editPatchButton).maxX, tab.maxX - 12, accuracy: 3, "Edit at the right edge")
        XCTAssertGreaterThan(frame(vc.outputPatchPopup).width, tab.width / 2, "the pop-up spans the width")
        XCTAssertEqual(frame(io.revealButton).maxX, tab.maxX - 12, accuracy: 3, "the file row ends at the same edge")
        // The path sits in a bordered field box that reaches the clear button; the control is small.
        let box = io.filePath.box
        XCTAssertEqual(box.borderWidth, 1)
        XCTAssertTrue(io.filePath.isDescendant(of: box))
        XCTAssertEqual(frame(box).maxX, frame(io.clearButton).minX - 8, accuracy: 3, "the box runs up to the buttons")
        XCTAssertEqual(io.filePath.controlSize, .small)
        for c in [vc.outputPatchPopup, vc.editPatchButton] as [NSControl] { XCTAssertEqual(c.controlSize, .small) }
        XCTAssertEqual(io.formatLabel.font, VideoIOControls.valueFont)
        XCTAssertEqual(io.outputFormatLabel.font, VideoIOControls.valueFont)
        // VoiceOver and a test read the file's path as the control's value.
        XCTAssertEqual(io.filePath.accessibilityValue() as? String, io.filePath.url?.path)
        XCTAssertTrue((io.filePath.accessibilityValue() as? String)?.hasSuffix("a.wav") == true)
        // The "File" label sits on the path text's baseline.
        func labelNamed(_ text: String, in view: NSView) -> NSTextField? {
            if let f = view as? NSTextField, f.stringValue == text { return f }
            return view.subviews.lazy.compactMap { labelNamed(text, in: $0) }.first
        }
        let fileLabel = try XCTUnwrap(labelNamed(loc("inspector.io.file"), in: vc.tabView))
        let labelBase = frame(fileLabel).maxY - fileLabel.firstBaselineOffsetFromTop
        let pathBase = frame(io.filePath).maxY - io.filePath.firstBaselineOffsetFromTop
        XCTAssertEqual(labelBase, pathBase, accuracy: 1.5, "label and path text share a baseline")
        // Show in Finder selects the file; the Basics tab's button does the same.
        var revealed: [URL] = []
        vc.revealFile = { revealed.append($0) }
        io.revealButton.performClick(nil)
        vc.revealTargetButton.performClick(nil)
        await assertEventually("both looks answered") { revealed.count == 2 }
        XCTAssertEqual(revealed, [try XCTUnwrap(io.filePath.url)].flatMap { [$0, $0] })
        XCTAssertEqual(io.soundLabel.stringValue, VideoIOControls.soundText(format))
        // The labels sit right-aligned in one column over both grids.
        XCTAssertEqual(io.soundTitle.alignment, .right)
        showCue(TestSnapshots.radio)
        await rig.sync()
        XCTAssertNil(store.mediaDurations[TestSnapshots.radio], "its file is missing")
        XCTAssertEqual(io.soundLabel.stringValue, loc("inspector.io.formatUnknown"))
        XCTAssertFalse(io.filePath.isHidden, "the path still shows")
        XCTAssertEqual(io.soundLabel.textColor, .secondaryLabelColor)
    }

    /// The reveal button looks for the file off the main thread: a slow volume gets a message in the
    /// inspector, a missing file the same, and nothing blocks.
    func testTheRevealButtonNeverBlocksAndSaysWhenTheFileIsNotReachedOrIsGone() async throws {
        showCue(TestSnapshots.radio)
        await rig.sync()
        let url = try XCTUnwrap(vc.targetPath.url)
        var revealed: [URL] = []
        vc.revealFile = { revealed.append($0) }
        // The look is held back, as a dead volume does: the click returns, and the wait runs out.
        let waits = ManualScheduler()
        vc.fileReach.scheduler = waits
        var held: (@MainActor () -> Void)?
        vc.fileReach.run = { work, deliver in held = { deliver(work()) } }
        vc.fileReach.exists = { _ in true }
        vc.revealTargetButton.performClick(nil)
        for _ in 0..<1000 where await waits.waitingCount == 0 { await Task.yield() }
        await waits.fire()
        await assertEventually("the message") {
            self.vc.messageLabel.stringValue
                == String(format: loc("showInFinder.unreachable"), url.lastPathComponent)
        }
        try XCTUnwrap(held)()
        held = nil
        XCTAssertTrue(revealed.isEmpty, "a late answer shows nothing")
        // Neither the file nor its folder is there.
        vc.fileReach.run = { work, deliver in deliver(work()) }
        vc.fileReach.exists = { _ in false }
        vc.revealTargetButton.performClick(nil)
        XCTAssertEqual(vc.messageLabel.stringValue, String(format: loc("showInFinder.missing"), url.lastPathComponent))
        XCTAssertTrue(revealed.isEmpty)
        await waits.fire()
    }

    /// The output-format line's words: a count and a rate, either alone while the other is not known.
    func testTheOutputFormatLineWords() {
        XCTAssertEqual(VideoIOControls.outputFormatText(outputs: 2, sampleRate: 48_000), "2 outputs, 48 kHz")
        XCTAssertEqual(VideoIOControls.outputFormatText(outputs: 1, sampleRate: 44_100), "1 output, 44.1 kHz")
        XCTAssertEqual(VideoIOControls.outputFormatText(outputs: 8, sampleRate: nil), "8 outputs")
        XCTAssertEqual(VideoIOControls.outputFormatText(outputs: 8, sampleRate: 0), "8 outputs")
        XCTAssertEqual(VideoIOControls.outputFormatText(outputs: nil, sampleRate: 96_000), "96 kHz")
    }

    private func outputsStatus(_ outputs: String) throws -> ServerMessage {
        let text = try Fixtures.text("server", "status")
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
        var status = try XCTUnwrap(object["status"] as? [String: Any])
        status["outputs"] = try JSONSerialization.jsonObject(with: Data(outputs.utf8))
        let data = try JSONSerialization.data(withJSONObject: ["type": "status", "status": status])
        return try ServerMessage.decode(String(decoding: data, as: UTF8.self))
    }

    private func mappings(_ patch: ModelID, device: String?) throws -> [PatchMappingEntry] {
        let resolution =
            device.map { #"{"type":"mapped","device":"\#($0)","channels":[0,1]}"# } ?? #"{"type":"unmapped"}"#
        let json = #"[{"patch":"\#(patch.raw)","resolution":\#(resolution)}]"#
        return try JSONDecoder().decode([PatchMappingEntry].self, from: Data(json.utf8))
    }

    /// The output format is the channels and rate of the device the patch plays on on this Mac, not
    /// the patch's own output count: a 2-output patch on a 6-channel device says 6; no device says so; a
    /// device that comes up at another rate re-draws the line (the `status` subscription).
    func testTheOutputFormatLineIsTheDevicesAndFollowsStatus() async throws {
        showCue(Self.intro)
        vc.tabView.selectTabViewItem(withIdentifier: "io")
        await rig.sync()
        let patch = try XCTUnwrap(store.model?.patches.first?.id)
        let line = vc.videoIO.outputFormatLabel
        let up =
            #"[{"name":"Scarlett 2i2","state":"up","primary":true,"sample_rate":48000,"channels":6,"block_frames":256}]"#
        XCTAssertEqual(store.receive(try outputsStatus(up)), .applied)
        vc.applyPatchMappings(try mappings(patch, device: "Scarlett 2i2"), devices: [])
        XCTAssertEqual(line.stringValue, "6 outputs, 48 kHz")
        // The same device at another rate: the line re-draws from the status push alone.
        let other = up.replacingOccurrences(of: "48000", with: "44100")
        XCTAssertEqual(store.receive(try outputsStatus(other)), .applied)
        XCTAssertEqual(line.stringValue, "6 outputs, 44.1 kHz")
        // A device not open yet: its channels from the device list, no rate.
        XCTAssertEqual(store.receive(try outputsStatus("[]")), .applied)
        vc.applyPatchMappings(
            try mappings(patch, device: "Scarlett 2i2"),
            devices: try JSONDecoder().decode(
                [DeviceEntry].self,
                from: Data(#"[{"name":"Scarlett 2i2","output_channels":4,"buffer_frames":256}]"#.utf8)))
        XCTAssertEqual(line.stringValue, "4 outputs")
        // No device on this Mac.
        vc.applyPatchMappings(try mappings(patch, device: nil), devices: [])
        XCTAssertEqual(line.stringValue, loc("inspector.io.outputFormatNoDevice"))
    }

    /// A device that is lost or gone does not keep its old format on the line: it says so, and says
    /// the format again when the device is back.
    func testTheOutputFormatLineSaysWhenTheDeviceIsNotConnected() async throws {
        showCue(Self.intro)
        vc.tabView.selectTabViewItem(withIdentifier: "io")
        await rig.sync()
        let patch = try XCTUnwrap(store.model?.patches.first?.id)
        let line = vc.videoIO.outputFormatLabel
        let up = #"[{"name":"Dev","state":"up","primary":true,"sample_rate":48000,"channels":2}]"#
        XCTAssertEqual(store.receive(try outputsStatus(up)), .applied)
        vc.applyPatchMappings(try mappings(patch, device: "Dev"), devices: [])
        XCTAssertEqual(line.stringValue, "2 outputs, 48 kHz")
        // The engine keeps the lost device in its status, with its old format.
        XCTAssertEqual(
            store.receive(try outputsStatus(up.replacingOccurrences(of: "\"up\"", with: "\"lost\""))), .applied)
        XCTAssertEqual(line.stringValue, loc("inspector.io.outputFormatNotConnected"))
        // The patch's resolution says its device is missing, and the list does not have it.
        XCTAssertEqual(store.receive(try outputsStatus("[]")), .applied)
        let gone = try JSONDecoder().decode(
            [PatchMappingEntry].self,
            from: Data(#"[{"patch":"\#(patch.raw)","resolution":{"type":"device_missing","device":"Dev"}}]"#.utf8))
        vc.applyPatchMappings(gone, devices: [])
        XCTAssertEqual(line.stringValue, loc("inspector.io.outputFormatNotConnected"))
        XCTAssertEqual(store.receive(try outputsStatus(up)), .applied)
        vc.applyPatchMappings(try mappings(patch, device: "Dev"), devices: [])
        XCTAssertEqual(line.stringValue, "2 outputs, 48 kHz")
        // A lost device the list still names (state lost) is not connected either; one listed and only
        // not open yet shows its channels from the list.
        func listed(_ state: String) throws -> [DeviceEntry] {
            try JSONDecoder().decode(
                [DeviceEntry].self,
                from: Data(
                    #"[{"name":"Dev","output_channels":2,"buffer_frames":256,"state":"\#(state)"}]"#.utf8))
        }
        XCTAssertEqual(store.receive(try outputsStatus("[]")), .applied)
        vc.applyPatchMappings(gone, devices: try listed("lost"))
        XCTAssertEqual(line.stringValue, loc("inspector.io.outputFormatNotConnected"))
        vc.applyPatchMappings(gone, devices: try listed("opening"))
        XCTAssertEqual(line.stringValue, "2 outputs")
    }

    /// Several Audio cues on one patch show that patch's device format; on different patches the line is empty.
    func testABatchOutputFormatIsTheSharedPatchsOrEmpty() async throws {
        try await reopen { try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 1) }
        await rig.sync()
        let patches = try XCTUnwrap(store.model?.patches.map(\.id))
        XCTAssertFalse(patches.isEmpty, "the show's patches are loaded")
        guard let patch = patches.first else { return }
        let up = #"[{"name":"Dev","state":"up","primary":true,"sample_rate":48000,"channels":2}]"#
        XCTAssertEqual(store.receive(try outputsStatus(up)), .applied)
        vc.applyPatchMappings(try mappings(patch, device: "Dev"), devices: [])
        let model = try XCTUnwrap(store.model)
        let audio = model.cueLists.flatMap(\.cues).filter { $0.kindType == "audio" }
        var a = try XCTUnwrap(audio.first)
        var b = a
        func on(_ cue: Cue, _ patch: String) throws -> Cue {
            var raw = cue.raw
            var kind = try XCTUnwrap(raw["kind"])
            kind.set("patch", .string(patch))
            raw.set("kind", kind)
            return try Cue(json: raw)
        }
        a = try on(a, patch.raw)
        b = try on(b, patch.raw)
        vc.renderOutputFormat([a, b], model: model)
        XCTAssertEqual(vc.videoIO.outputFormatLabel.stringValue, "2 outputs, 48 kHz")
        b = try on(b, "no-such-patch")
        vc.renderOutputFormat([a, b], model: model)
        XCTAssertEqual(vc.videoIO.outputFormatLabel.stringValue, "", "mixed patches")
        XCTAssertEqual(vc.videoIO.outputFormatRow?.isHidden, true, "a line with nothing to say leaves its row out")
    }

    /// A cue with no file shows "No file" where the path would be, with its clear button off, and the
    /// output section (patch, its format, the rule) stays.
    func testAnAudioCueWithNoFileShowsNoFileInPlaceOfThePath() async throws {
        showCue(Self.intro)
        vc.tabView.selectTabViewItem(withIdentifier: "io")
        guard case .success = await store.send(command: .setProperty(Self.intro, .media(nil))) else {
            return XCTFail("clearing the file")
        }
        await assertEventually { self.vc.videoIO.filePath.url == nil }
        let io = vc.videoIO
        XCTAssertEqual(io.filePath.pathItems.map(\.title), [loc("inspector.io.noFile")])
        XCTAssertFalse(io.clearButton.isEnabled)
        XCTAssertFalse(io.divider.isHidden)
        XCTAssertEqual(io.patchRow?.isHidden, false)
        // The note sits in the same bordered box as the path, on the "File" label's baseline.
        vc.view.layoutSubtreeIfNeeded()
        XCTAssertFalse(io.filePath.box.isHidden)
        XCTAssertEqual(io.filePath.box.borderWidth, 1)
        XCTAssertTrue(io.filePath.isDescendant(of: io.filePath.box))
        XCTAssertGreaterThan(io.filePath.box.frame.width, 100, "the same wide box as with a file")
        func find(_ text: String, in view: NSView) -> NSTextField? {
            if let f = view as? NSTextField, f.stringValue == text { return f }
            return view.subviews.lazy.compactMap { find(text, in: $0) }.first
        }
        let title = try XCTUnwrap(find(loc("inspector.io.file"), in: vc.tabView))
        func base(_ v: NSView) -> CGFloat {
            v.convert(v.bounds, to: nil).maxY - v.firstBaselineOffsetFromTop
        }
        XCTAssertEqual(base(title), base(io.filePath), accuracy: 1.5, "label and note share a baseline")
        // No file, so no format to name: the rows leave out their empty values.
        XCTAssertEqual(io.soundRow?.isHidden, true, "an Audio cue with no file has no Format row")
    }

    /// A cue whose file is missing says so beside the path on the I/O tab, as the Basics tab does.
    func testACueWhoseFileIsMissingSaysSoOnTheIOTab() async throws {
        showCue(Self.intro)
        vc.tabView.selectTabViewItem(withIdentifier: "io")
        await rig.sync()
        XCTAssertTrue(vc.videoIO.fileProblem.isHidden, "a file that is there says nothing")
        guard case .success = await store.send(command: .setProperty(Self.intro, .media("media/not-there.wav")))
        else { return XCTFail("media") }
        try await rig.advance(0.5)
        await assertEventually("the reason shows") { !self.vc.videoIO.fileProblem.isHidden }
        XCTAssertEqual(vc.videoIO.fileProblem.stringValue, loc("inspector.target.fileMissing"))
        XCTAssertFalse(vc.videoIO.filePath.isHidden, "the path still shows")
    }

    func testAMonoFileGivesTheMatrixOneRow() async throws {
        try await reopen { try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 1) }
        showCue(Self.intro)
        await assertEventually { self.vc.audioLevels.matrix.inputs == 1 }
        try assertRows(1, vc.audioLevels.matrix)
    }

    func testAMissingFileKeepsTheStereoRowsAndNeverCrashes() async throws {
        showCue(TestSnapshots.radio)
        await rig.sync()
        XCTAssertNil(store.mediaDurations[TestSnapshots.radio], "its file is missing")
        try assertRows(InspectorViewController.defaultInputs, vc.audioLevels.matrix)
    }

    func testPointingTheCueAtAnotherFileChangesTheRows() async throws {
        try await reopen {
            try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6)
            try writeWAV(self.media($0, "d.wav"), seconds: 1, channels: 1)
        }
        showCue(Self.intro)
        await assertEventually { self.vc.audioLevels.matrix.inputs == 6 }
        try await relink(Self.intro, to: "media/d.wav")
        await assertEventually { self.vc.audioLevels.matrix.inputs == 1 }
        try assertRows(1, vc.audioLevels.matrix)
        // The file going away leaves the rows for an unknown file, not the old file's six or one.
        try await relink(Self.intro, to: "media/gone.wav")
        await assertEventually { self.vc.audioLevels.matrix.inputs == InspectorViewController.defaultInputs }
        try assertRows(InspectorViewController.defaultInputs, vc.audioLevels.matrix)
    }

    func testAFadeShowsTheRowsOfTheCueItFades() async throws {
        try await reopen { try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6) }
        showCue(Self.fade)
        await assertEventually { self.vc.fadeLevels.matrix.inputs == 6 }
        try assertRows(6, vc.fadeLevels.matrix)
    }

    func testAFadeFollowsItsTargetWhenTheTargetsFileChangesAfterItWasSelected() async throws {
        try await reopen {
            try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6)
            try writeWAV(self.media($0, "d.wav"), seconds: 1, channels: 3)
        }
        showCue(Self.fade)
        await assertEventually { self.vc.fadeLevels.matrix.inputs == 6 }
        try await relink(Self.intro, to: "media/d.wav")
        await assertEventually { self.vc.fadeLevels.matrix.inputs == 3 }
        try assertRows(3, vc.fadeLevels.matrix)
    }

    func testAFadeOfAGroupShowsTheMostChannelsOfTheCuesInsideIt() async throws {
        try await reopen {
            try writeWAV(self.media($0, "d.wav"), seconds: 1, channels: 3)
            try writeWAV(self.media($0, "r.wav"), seconds: 1, channels: 5)
            try editShow($0.appendingPathComponent("Demo.openlab")) { ws in
                guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue,
                    var kind = cues[1]["kind"]
                else { return XCTFail("the demo show has no fade") }
                kind.set("target", .string(TestSnapshots.group.raw))
                cues[1].set("kind", kind)
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
            }
        }
        showCue(Self.fade)
        await assertEventually { self.vc.fadeLevels.matrix.inputs == 5 }
        try assertRows(5, vc.fadeLevels.matrix)
    }

    func testRowsHoldDuringAGestureAndFollowTheFileWhenItEnds() async throws {
        try await reopen {
            try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6)
            try writeWAV(self.media($0, "d.wav"), seconds: 1, channels: 1)
        }
        showCue(Self.intro)
        await assertEventually { self.vc.audioLevels.matrix.inputs == 6 }
        vc.audioLevels.beginGesture()
        try await relink(Self.intro, to: "media/d.wav")
        await assertEventually { self.store.mediaDurations[Self.intro]?.fileChannels == 1 }
        await rig.sync()
        XCTAssertEqual(vc.audioLevels.matrix.inputs, 6, "the grid does not move under a drag")
        vc.audioLevels.endGesture()
        await assertEventually { self.vc.audioLevels.matrix.inputs == 1 }
    }

    /// Another client sets the cue's master to `db`; returns once this app's model has it.
    private func peerSetsMaster(_ db: Double) async throws {
        let peer = Rig(engine: rig.testEngine, workspace: rig.doc)
        guard await peer.connect() else { return XCTFail("the peer did not connect") }
        defer { peer.client.stop() }
        var levels = try XCTUnwrap(peer.store.model?.cue(Self.intro)?.raw["kind"]?["levels"])
        levels.set("master_db", .double(db))
        guard case .success = await peer.store.send(command: .setProperty(Self.intro, .kindFields(["levels": levels])))
        else { return XCTFail("the peer's edit was refused") }
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(db) }
    }

    private func typeInto(_ field: NSTextField, _ text: String) throws {
        // A level is typed in its box, which a double-click (or Return) opens.
        for p in [vc.audioLevels, vc.fadeLevels] where field === p.levelField { p.beginTyping(p.selection) }
        let editor = try XCTUnwrap(field.currentEditor(), "the field is being edited")
        editor.string = text
        // What the field editor posts as each character goes in.
        (field.delegate as? NSTextFieldDelegate)?.controlTextDidChange?(
            Notification(name: NSControl.textDidChangeNotification, object: field))
    }

    func testAPeersChangeDuringTypingIsNotWrittenBackByTheCommit() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        p.select(.output(1))
        try typeInto(p.levelField, "-6")
        try await peerSetsMaster(-20)
        XCTAssertEqual(p.levels?.master, -20, "the panel took the peer's level while the text was held")
        window.makeFirstResponder(nil)
        await assertEventually { self.sent.contains { self.kindOf($0.command) != nil } }
        let levels = lastKind?["levels"]
        XCTAssertEqual(levels?["outputs"]?.arrayValue?[1]["db"], .double(-6))
        XCTAssertNotEqual(levels?["master_db"], .double(0), "the commit did not put the master back to 0")
        // The commit's change reaches the model in a broadcast, which a reply can overtake: wait for it.
        await assertEventually("the commit reached the model") {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[1]["db"] == .double(-6)
        }
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["master_db"], .double(-20), "the peer's level survives")
    }

    func testLeavingAFieldWithoutTypingTakesAPeersChangeAndWritesNothing() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        p.beginTyping(p.selection)  // the box opens for typing
        XCTAssertNotNil(p.levelField.currentEditor())
        try await peerSetsMaster(-20)
        await assertEventually { p.levelField.stringValue == LevelText.format(-20) }
        window.makeFirstResponder(nil)
        await rig.sync()
        XCTAssertFalse(sent.contains { kindOf($0.command) != nil }, "nothing was typed, nothing is sent")
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["master_db"], .double(-20))
        // The next fader move starts from the peer's level, not a stale 0.
        drag(p, to: [-10])
        await assertEventually { self.sent.contains { self.kindOf($0.command) != nil } }
        XCTAssertEqual(lastKind?["levels"]?["master_db"], .double(-10))
        XCTAssertEqual(lastKind?["levels"]?["outputs"]?.arrayValue?.count, 2)
    }

    /// A key the field editor turns into a command (Return, Esc), through the panel's delegate as
    /// the real editor does.
    private func press(_ selector: Selector, in field: NSTextField) throws {
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView, "the field is being edited")
        let handled = (field.delegate as? NSTextFieldDelegate)?.control?(
            field, textView: editor, doCommandBy: selector)
        XCTAssertEqual(handled, true)
    }

    private var escape: Selector { #selector(NSResponder.cancelOperation(_:)) }
    private var returnKey: Selector { #selector(NSResponder.insertNewline(_:)) }

    func testRowsFollowTheFileAfterAReturnCommit() async throws {
        try await reopen {
            try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6)
            try writeWAV(self.media($0, "d.wav"), seconds: 1, channels: 1)
        }
        showCue(Self.intro)
        let p = vc.audioLevels
        await assertEventually { p.matrix.inputs == 6 }
        p.select(.cross(input: 1, output: 0))
        try typeInto(p.levelField, "-6")
        try press(returnKey, in: p.levelField)
        await assertEventually { self.sent.contains { self.kindOf($0.command) != nil } }
        XCTAssertEqual(lastKind?["levels"]?["crosspoints"]?.arrayValue?.first?["db"], .double(-6))
        try await relink(Self.intro, to: "media/d.wav")
        await assertEventually { p.matrix.inputs == 1 }
        XCTAssertEqual(p.selection, .master)
    }

    /// Types "-6" in the master field and presses Esc: the text is dropped and typing is over.
    private func typeAndEscape(_ p: LevelsPanel) throws {
        try typeInto(p.levelField, "-6")
        try press(escape, in: p.levelField)
        XCTAssertEqual(p.levelField.stringValue, LevelText.format(p.levels?.master ?? 0), "the typed text is gone")
    }

    func testAfterEscTheFaderAndTheFieldAgreeAndLeavingTheFieldWritesNothingMore() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        try typeAndEscape(p)
        drag(p, to: [-10])
        await assertEventually { self.sent.contains { self.kindOf($0.command) != nil } }
        XCTAssertEqual(p.levelField.stringValue, LevelText.format(-10), "the field follows the fader")
        let before = sent.count
        p.beginTyping(p.selection)  // the box opens for typing
        window.makeFirstResponder(nil)
        await rig.sync()
        XCTAssertEqual(sent.count, before, "clicking in and out with nothing typed sends nothing")
        // The drag's own broadcast may still be on its way: a sync doesn't wait for broadcasts.
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-10) }
    }

    func testADragStartedWhileTypingCommitsTheTextFirstAndLeavingTheFieldWritesNothingOverIt() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        try typeInto(p.levelField, "-6")
        drag(p, to: [-10])
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-10) }
        XCTAssertEqual(p.levelField.stringValue, LevelText.format(-10), "the field follows the fader")
        let before = sent.count
        window.makeFirstResponder(nil)
        await rig.sync()
        XCTAssertEqual(sent.count, before, "leaving the field writes nothing over the drag")
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["master_db"], .double(-10))
    }

    func testAfterEscAPeersChangeIsTakenAndNotWrittenBack() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        try typeAndEscape(p)
        try await peerSetsMaster(-20)
        await assertEventually { p.levelField.stringValue == LevelText.format(-20) }
        p.beginTyping(p.selection)  // the box opens for typing
        window.makeFirstResponder(nil)
        await rig.sync()
        XCTAssertFalse(sent.contains { kindOf($0.command) != nil })
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["master_db"], .double(-20))
    }

    func testAfterEscTheRowsFollowTheFile() async throws {
        try await reopen {
            try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6)
            try writeWAV(self.media($0, "d.wav"), seconds: 1, channels: 1)
        }
        showCue(Self.intro)
        let p = vc.audioLevels
        await assertEventually { p.matrix.inputs == 6 }
        try typeAndEscape(p)
        try await relink(Self.intro, to: "media/d.wav")
        await assertEventually { p.matrix.inputs == 1 }
    }

    func testLeavingAFieldWhoseLevelDoesNotRoundTripThroughItsTextWritesNothing() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        try await peerSetsMaster(-6.25)
        await assertEventually { p.levels?.master == -6.25 }
        XCTAssertEqual(p.levelField.stringValue, LevelText.format(-6.25), "shown to one decimal")
        p.beginTyping(p.selection)  // the box opens for typing
        window.makeFirstResponder(nil)
        await rig.sync()
        XCTAssertFalse(sent.contains { kindOf($0.command) != nil }, "nothing was typed, nothing is sent")
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["master_db"], .double(-6.25))
    }

    func testTheModelsLevelsReplaceAnEditThatIsTakenBack() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        let before = try XCTUnwrap(p.levels)
        try typeInto(p.levelField, "-6")
        try press(returnKey, in: p.levelField)
        XCTAssertEqual(p.levels?.master, -6)
        // What the inspector does when the engine refuses the edit: show the model's levels again.
        p.show(before, inputs: p.matrix.inputs, outputs: p.matrix.outputCount)
        XCTAssertEqual(p.levels?.master, before.master)
        XCTAssertEqual(p.levelField.stringValue, LevelText.format(before.master ?? 0))
    }

    func testATypedLevelStaysOnItsCrosspointWhenTheFileLosesThatRow() async throws {
        try await reopen {
            try writeWAV(self.media($0, "a.wav"), seconds: 1, channels: 6)
            try writeWAV(self.media($0, "d.wav"), seconds: 1, channels: 1)
        }
        showCue(Self.intro)
        let p = vc.audioLevels
        await assertEventually { p.matrix.inputs == 6 }
        p.select(.cross(input: 1, output: 0))
        try typeInto(p.levelField, "-6")
        try await relink(Self.intro, to: "media/d.wav")
        await assertEventually { self.store.mediaDurations[Self.intro]?.fileChannels == 1 }
        await rig.sync()
        XCTAssertEqual(p.selection, .cross(input: 1, output: 0), "the selection did not move under the text")
        XCTAssertEqual(p.matrix.inputs, 6, "the grid waits for the end of the edit")
        window.makeFirstResponder(nil)
        await assertEventually { self.sent.contains { self.kindOf($0.command) != nil } }
        let levels = lastKind?["levels"]
        XCTAssertNotEqual(levels?["master_db"], .double(-6), "the master did not take the text")
        XCTAssertEqual(levels?["crosspoints"]?.arrayValue?.first?["db"], .double(-6))
        await assertEventually { p.matrix.inputs == 1 }
        XCTAssertEqual(p.selection, .master)
    }

    func testACrosspointBeyondTheFilesChannelsSurvivesAnEdit() async throws {
        try await reopen { show in
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue,
                    var kind = cues[0]["kind"], var levels = kind["levels"]
                else { return XCTFail("the demo show has no first cue") }
                levels.set(
                    "crosspoints",
                    .array([.object(["input": .int(4), "output": .int(0), "db": .double(-3), "mute": .bool(false)])]))
                kind.set("levels", levels)
                cues[0].set("kind", kind)
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
            }
        }
        showCue(Self.intro)
        await assertEventually { self.store.mediaDurations[Self.intro]?.fileChannels == 2 }
        let p = vc.audioLevels
        XCTAssertEqual(p.matrix.inputs, 2, "the saved route to channel 5 has no row in a stereo file")
        type(p, "-6")
        await assertEventually { self.sent.contains { self.kindOf($0.command) != nil } }
        XCTAssertEqual(lastKind?["levels"]?["master_db"], .double(-6))
        let points = lastKind?["levels"]?["crosspoints"]?.arrayValue ?? []
        XCTAssertEqual(points.first?["input"], .double(4), "the hidden route is kept")
        XCTAssertEqual(points.first?["db"], .double(-3))
    }

    /// A Fade with no target (no output columns) or a cue of one, two or eight outputs: the "inputs" and
    /// "crosspoints" captions each lie over their own columns and never over each other.
    func testTheInputsAndCrosspointsCaptionsNeverOverlap() {
        let font: [NSAttributedString.Key: Any] = [.font: LevelMatrixView.labelFont]
        for outputs in [0, 1, 2, 8] {
            let places = LevelMatrixView.captionPlaces(outputCount: outputs)
            let frames = places.map {
                NSRect(origin: $0.at, size: NSAttributedString(string: $0.text, attributes: font).size())
            }
            XCTAssertEqual(places.first?.text, loc("levels.inputs"))
            XCTAssertLessThanOrEqual(
                frames[0].maxX, LevelMatrixView.headW, "inputs over the row heads, \(outputs) outputs")
            if outputs == 0 {
                XCTAssertEqual(places.count, 1, "no crosspoints caption with no column to name")
                continue
            }
            XCTAssertEqual(places.count, 2)
            XCTAssertLessThan(frames[0].maxX, frames[1].minX, "apart with \(outputs) outputs: \(frames)")
            XCTAssertLessThanOrEqual(
                frames[1].maxX, LevelMatrixView.headW + CGFloat(outputs) * LevelMatrixView.cellW + 0.5,
                "crosspoints inside its columns with \(outputs) outputs")
        }
    }

    /// Long names that differ only at the end stay apart under the faders: cut in the middle, each
    /// within its column.
    func testLongOutputNamesAreCutInTheMiddleAndStayApart() {
        let m = LevelMatrixView()
        m.outputNames = ["Surround L", "Surround R", "C"]
        let a = m.columnLabel(0)
        let b = m.columnLabel(1)
        XCTAssertNotEqual(a, b)
        XCTAssertTrue(a.hasSuffix("L") && b.hasSuffix("R"), "\(a) \(b)")
        for label in [a, b] {
            let width = (label as NSString).size(withAttributes: [.font: LevelMatrixView.labelFont]).width
            XCTAssertLessThanOrEqual(width, LevelMatrixView.cellW - 4, label)
        }
        XCTAssertEqual(m.columnLabel(2), "C")
        XCTAssertEqual(m.columnLabel(3), "4", "no name: the number")
    }

    // MARK: Cue outputs above 64 (a patch has up to 128)

    /// Reopens the demo show with cue `index`'s `levels` changed by `edit`, and its patch given as
    /// many cue outputs as those levels name (the Levels tab shows the patch's count).
    /// `patchOutputs`: the patch is given that many cue outputs, `patchCrosspoints` its routing to
    /// device outputs; `tone`: the cue's file is a tone that long, of `channels` channels.
    private func reopenWithLevels(
        ofCue index: Int, patchOutputs: Int? = nil, patchCrosspoints: [JSONValue] = [], tone: Double? = nil,
        channels: Int = 2, on engine: TestEngine? = nil, _ edit: @escaping (inout JSONValue) -> Void
    ) async throws {
        try await reopen(on: engine) { show in
            if let tone {
                try writeWAV(show.appendingPathComponent("media/a.wav"), seconds: tone, channels: channels)
            }
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                guard var lists = ws["cue_lists"]?.arrayValue, var cues = lists.first?["cues"]?.arrayValue,
                    cues.indices.contains(index), var kind = cues[index]["kind"]
                else { return XCTFail("the demo show has no cue \(index)") }
                var levels = kind["levels"] ?? .object([:])
                edit(&levels)
                kind.set("levels", levels)
                cues[index].set("kind", kind)
                lists[0].set("cues", .array(cues))
                ws.set("cue_lists", .array(lists))
                let wanted = levels["outputs"]?.arrayValue?.count ?? 0
                if var patches = ws["patches"]?.arrayValue, let outputs = patches.first?["outputs"]?.arrayValue,
                    let first = outputs.first, wanted > outputs.count
                {
                    patches[0].set("outputs", .array(Array(repeating: first, count: wanted)))
                    ws.set("patches", .array(patches))
                }
                if let patchOutputs, var patches = ws["patches"]?.arrayValue,
                    let first = patches.first?["outputs"]?.arrayValue?.first
                {
                    patches[0].set("outputs", .array(Array(repeating: first, count: patchOutputs)))
                    patches[0].set("crosspoints", .array(patchCrosspoints))
                    ws.set("patches", .array(patches))
                }
            }
        }
    }

    private static func cross(_ input: Int, _ output: Int, _ db: Double) -> JSONValue {
        .object(["input": .int(Int64(input)), "output": .int(Int64(output)), "db": .double(db), "mute": .bool(false)])
    }

    /// The crosspoint of `levels` from `input` to `output`, if listed.
    private func crosspoint(_ levels: JSONValue?, _ input: Double, _ output: Double) -> JSONValue? {
        levels?["crosspoints"]?.arrayValue?.first { $0["input"] == .double(input) && $0["output"] == .double(output) }
    }

    /// A cue routed to cue output 101 keeps that routing, its level there and its gang when a level
    /// on a low output is edited in the inspector, and undo puts back exactly what it had.
    func testRoutingToACueOutputAbove64SurvivesAnInspectorEditAndUndo() async throws {
        try await reopenWithLevels(ofCue: 0) { levels in
            levels.set(
                "outputs", .array(Array(repeating: .object(["db": .double(-1), "mute": .bool(false)]), count: 101)))
            levels.set(
                "crosspoints", .array([Self.cross(0, 0, 0), Self.cross(1, 1, 0), Self.cross(0, 100, -3)]))
            levels.set("gangs", .array([.array([.int(99), .int(100)])]))
        }
        showCue(Self.intro)
        let before = try XCTUnwrap(modelKind(Self.intro)?["levels"])
        XCTAssertEqual(crosspoint(before, 0, 100)?["db"], .double(-3), "the engine keeps the route to output 101")
        let p = vc.audioLevels
        XCTAssertEqual(p.matrix.outputCount, 101, "the tab shows every output of the patch")
        p.select(.output(1))
        type(p, "-3.5")
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[1]["db"] == .double(-3.5)
        }
        let after = modelKind(Self.intro)?["levels"]
        XCTAssertEqual(crosspoint(after, 0, 100)?["db"], .double(-3), "the route above 64 survives the edit")
        XCTAssertEqual(after?["crosspoints"]?.arrayValue?.count, 3)
        XCTAssertEqual(after?["outputs"]?.arrayValue?.count, 101)
        XCTAssertEqual(after?["outputs"]?.arrayValue?[100]["db"], .double(-1))
        XCTAssertEqual(after?["gangs"], .array([.array([.double(99), .double(100)])]))
        _ = await store.undo()
        await assertEventually("undo restores the levels exactly") { self.modelKind(Self.intro)?["levels"] == before }
    }

    /// A Fade's levels for cue output 101 and its crosspoint there survive an edit of its main
    /// level in the Fade tab, and undo restores them exactly.
    func testAFadesLevelsAbove64SurviveAnInspectorEditAndUndo() async throws {
        try await reopenWithLevels(ofCue: 1) { levels in
            var outputDb = Array(repeating: JSONValue.null, count: 101)
            outputDb[100] = .double(-10)
            levels.set("output_db", .array(outputDb))
            levels.set(
                "crosspoints",
                .array([.object(["input": .int(0), "output": .int(100), "db": .double(-6)])]))
        }
        showCue(Self.fade)
        let before = try XCTUnwrap(modelKind(Self.fade)?["levels"])
        XCTAssertEqual(before["output_db"]?.arrayValue?.count, 101, "the engine keeps the level for output 101")
        let p = vc.fadeLevels
        p.select(.master)
        type(p, "-6")
        await assertEventually { self.modelKind(Self.fade)?["levels"]?["master_db"] == .double(-6) }
        let after = modelKind(Self.fade)?["levels"]
        XCTAssertEqual(after?["output_db"]?.arrayValue?.count, 101)
        XCTAssertEqual(after?["output_db"]?.arrayValue?[100], .double(-10))
        XCTAssertEqual(crosspoint(after, 0, 100)?["db"], .double(-6))
        _ = await store.undo()
        await assertEventually("undo restores the levels exactly") { self.modelKind(Self.fade)?["levels"] == before }
    }

    /// "Set defaults" on a cue of 100 outputs is taken by the engine: every output at 0 dB, file
    /// channel n to output n for the 64 channels a file can have.
    func testSetDefaultsOnACueOf100OutputsChangesItsLevels() async throws {
        try await reopenWithLevels(ofCue: 0) { levels in
            levels.set(
                "outputs", .array(Array(repeating: .object(["db": .double(-6), "mute": .bool(false)]), count: 100)))
            levels.set("crosspoints", .array([]))
        }
        showCue(Self.intro)
        let p = vc.audioLevels
        fire(p.defaultButton)
        await assertEventually("the engine takes the edit") {
            self.modelKind(Self.intro)?["levels"]?["crosspoints"]?.arrayValue?.count == 64
        }
        let levels = modelKind(Self.intro)?["levels"]
        XCTAssertEqual(levels?["outputs"]?.arrayValue?.count, 100)
        XCTAssertEqual(levels?["outputs"]?.arrayValue?[99]["db"], .double(0))
        XCTAssertEqual(crosspoint(levels, 63, 63)?["db"], .double(0))
        XCTAssertNil(crosspoint(levels, 64, 64))
    }

    // MARK: 128 cue outputs (AUD-02, AUD-19)

    /// The patch's cue output 100 also goes to device output 1, so what that output plays is heard
    /// there (the device's first output carries nothing else when only output 100 is routed).
    private static let output100ToDevice1 = JSONValue.object([
        "output": .int(99), "device_output": .int(0), "db": .double(0),
    ])
    private static let patch: ModelID = "00000000-0000-0000-0000-000000000001"

    /// Every one of 128 outputs at `db`, unmuted.
    private static func outputs128(_ db: Double = 0) -> JSONValue {
        .array(Array(repeating: .object(["db": .double(db), "mute": .bool(false)]), count: 128))
    }

    /// The window on screen with its meters running (a meter registers only while shown).
    private func showMeters(_ p: LevelsPanel) {
        window.orderFront(nil)
        p.meter.updateLive()
        XCTAssertGreaterThan(store.meters.visibleCount, 0, "the Levels tab's meter is on screen")
    }

    /// Moves the show on by `seconds` of device time.
    private func play(_ seconds: Double) async throws { try await rig.advance(seconds) }

    /// The loudest the cue's meter channel `channel` and the device's first output get over three
    /// tenths of a second, after a tenth to let an edit reach the sound.
    private func heard(_ cue: ModelID, channel: Int) async throws -> (meter: Float, device: Float) {
        try await play(0.1)
        store.meters.reset()
        rig.wire.resetDevicePeaks()
        var meter: Float = 0
        for _ in 0..<3 {
            try await play(0.1)
            store.meters.tick(0)
            meter = max(meter, store.meters.level(.cue(cue), channel: channel))
        }
        return (meter, rig.wire.devicePeaks[Self.patch]?.first ?? 0)
    }

    /// Types `text` in the box of `slot` as a double-click on it does: the field opens over the box.
    private func typeInBox(_ p: LevelsPanel, _ slot: LevelSet.Slot, _ text: String) {
        p.beginTyping(slot)
        XCTAssertFalse(p.levelField.isHidden, "the box opens for typing")
        XCTAssertEqual(
            p.levelField.frame, p.board.convert(p.matrix.rect(of: slot), from: p.matrix).insetBy(dx: 1, dy: 0))
        type(p, text)
    }

    /// What of `view` (in its own coordinates) shows inside the panel's scroll view.
    private func shown(_ p: LevelsPanel, _ rect: NSRect, of view: NSView) -> NSRect {
        let clip = p.scroll.contentView
        return clip.convert(rect, from: view).intersection(clip.bounds)
    }

    /// The panel's board and everything on it lie inside its scroll view, which lies inside the tab.
    private func assertInsideTheTab(_ p: LevelsPanel, line: UInt = #line) throws {
        let tab = try XCTUnwrap(p.scroll.superview)
        XCTAssertTrue(tab.bounds.contains(p.scroll.frame), "the levels scroll view lies inside the tab", line: line)
        XCTAssertTrue(p.scroll.documentView === p.board, line: line)
        XCTAssertTrue(p.board.bounds.contains(p.matrix.frame), "the matrix lies on the board", line: line)
        for (n, f) in p.faders.enumerated() {
            XCTAssertTrue(p.board.bounds.contains(f.frame), "fader \(n) lies on the board", line: line)
        }
        if p.meter.superview != nil {
            XCTAssertTrue(p.board.bounds.contains(p.meter.frame), "the meter lies on the board", line: line)
        }
    }

    /// Checklist: a cue on a 128-output patch is selected → the Levels tab shows all 128 outputs
    /// inside its horizontal scroll, each with its value box and fader; scrolling stays smooth.
    func testACueOnA128OutputPatchShowsAll128OutputsInsideTheLevelsTabsScroll() async throws {
        // The cue's own levels name two outputs, as a cue made before its patch grew does.
        try await reopenWithLevels(ofCue: 0, patchOutputs: 128, tone: 6) { _ in }
        showCue(Self.intro)
        let p = vc.audioLevels
        vc.view.layoutSubtreeIfNeeded()
        XCTAssertEqual(p.matrix.outputCount, 128)
        XCTAssertEqual(p.faders.count, 129, "the main fader and one per output")
        // Playing, so its meters are drawn (a cue not playing has no meter bars).
        showMeters(p)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        try await play(0.2)
        store.meters.tick(0)
        XCTAssertEqual(store.meters.channelCount(.cue(Self.intro)), 128)
        XCTAssertEqual(p.meter.columns?.count, 128, "a meter beside each output's fader")
        let m = p.matrix
        XCTAssertEqual(m.frame.width, LevelMatrixView.headW + 128 * LevelMatrixView.cellW)
        XCTAssertEqual(m.slot(at: NSPoint(x: m.bounds.maxX - 1, y: 1)), .output(127))
        XCTAssertEqual(m.columnLabel(127), "128", "an unnamed output shows its number")
        try assertInsideTheTab(p)
        // Each box has its fader above it, in its own column.
        for o in [0, 63, 64, 99, 127] {
            let box = p.board.convert(m.rect(of: .output(o)), from: m)
            XCTAssertEqual(p.faders[o + 1].frame.midX, box.midX, "fader \(o + 1) is over its box")
            XCTAssertLessThan(p.faders[o + 1].frame.maxY, box.minY)
        }
        // The boxes are wider than the tab: it scrolls sideways to the last, then back.
        let clip = p.scroll.contentView
        XCTAssertLessThan(clip.bounds.width, p.board.frame.width, "the outputs are wider than the tab")
        XCTAssertTrue(p.scroll.hasHorizontalScroller)
        let views = p.board.subviews
        let last = m.rect(of: .output(127))
        m.scrollToVisible(last)
        XCTAssertEqual(shown(p, last, of: m).size, last.size, "output 128's box is in view")
        XCTAssertEqual(shown(p, m.rect(of: .master), of: m).width, 0, "the main box has scrolled out")
        _ = try renderView(vc.view)
        // Smooth: scrolling and drawing make no views, and a draw paints only the meters in view.
        XCTAssertTrue(p.board.subviews.elementsEqual(views, by: ===), "no view is made or dropped by scrolling")
        #if DEBUG
            let inView = Int(clip.bounds.width / LevelMatrixView.cellW) + 2
            XCTAssertGreaterThan(p.meter.drawnColumns, 0, "the meters in view are drawn")
            XCTAssertLessThanOrEqual(p.meter.drawnColumns, inView, "only the meters in view are drawn")
        #endif
        m.scrollToVisible(m.rect(of: .master))
        XCTAssertEqual(shown(p, m.rect(of: .master), of: m).size, m.rect(of: .master).size, "back to the main box")
        // The model shown again (an edit elsewhere): the same faders, not new ones.
        type(p, "-1")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-1) }
        XCTAssertTrue(p.board.subviews.elementsEqual(views, by: ===), "showing the cue again keeps its views")
        _ = try renderView(vc.view)
    }

    /// Checklist: a level on output 100 is typed → that output's level changes in the engine and is
    /// heard; one undo restores it.
    func testALevelTypedOnOutput100ChangesInTheEngineIsHeardAndOneUndoRestoresIt() async throws {
        try await reopenWithLevels(ofCue: 0, patchOutputs: 128, patchCrosspoints: [Self.output100ToDevice1], tone: 6) {
            $0.set("outputs", Self.outputs128())
            $0.set("crosspoints", .array([Self.cross(0, 99, 0)]))
        }
        showCue(Self.intro)
        let p = vc.audioLevels
        showMeters(p)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let before = try await heard(Self.intro, channel: 99)
        XCTAssertGreaterThan(before.meter, 0.01, "output 100's meter shows the tone")
        XCTAssertGreaterThan(before.device, 0.01, "output 100 is heard on the device")

        typeInBox(p, .output(99), "-20")
        await assertEventually("the engine has the level") {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[99]["db"] == .double(-20)
        }
        XCTAssertTrue(p.levelField.isHidden, "the box closes")
        XCTAssertEqual(p.levelField.stringValue, "-20.0", "the box shows the level")
        XCTAssertEqual(p.faders[100].doubleValue, -20, "output 100's fader is at the level")
        XCTAssertEqual(p.matrix.levels?.db(.output(99)), -20)
        let quieter = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(Double(quieter.meter / before.meter), 0.1, accuracy: 0.02, "20 dB down on the meter")
        XCTAssertEqual(Double(quieter.device / before.device), 0.1, accuracy: 0.02, "20 dB down where it is heard")

        guard case .success = await store.undo() else { return XCTFail("undo") }
        await assertEventually("one undo restores it") {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[99]["db"] == .double(0)
        }
        await assertEventually { p.levelField.stringValue == "0.0" }
        XCTAssertEqual(p.faders[100].doubleValue, 0)
        let restored = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(Double(restored.device / before.device), 1, accuracy: 0.05, "heard as before")
    }

    /// A show whose Intro tone plays out of device output 1 only, with the demo Fade aimed at it.
    private func reopenForLivePreview(on engine: TestEngine? = nil) async throws {
        try await reopenWithLevels(
            ofCue: 0, patchOutputs: 128, patchCrosspoints: [Self.output100ToDevice1], tone: 6, on: engine
        ) {
            $0.set("outputs", Self.outputs128())
            $0.set("crosspoints", .array([Self.cross(0, 99, 0)]))
        }
    }

    /// The demo Fade aimed at the Intro cue, as an operator sets its Target.
    private func aimFadeAtIntro() async {
        guard case .success = await store.send(command: .setProperty(Self.fade, .target(Self.intro))) else {
            return XCTFail("target")
        }
        // Half a second long and it leaves its target playing, so the level it ends on is heard.
        guard case .success = await store.send(command: .setProperty(Self.fade, .duration(0.5))),
            case .success = await store.send(
                command: .setProperty(Self.fade, .kindFields(["stop_target_when_done": .bool(false)])))
        else { return XCTFail("fade settings") }
        await assertEventually { self.modelKind(Self.fade) != nil && self.store.problems[Self.fade]?.isEmpty != false }
    }

    /// Live fade preview on, an Audio cue playing, a Fade cue targeting it selected → a level in the
    /// Fade's Levels tab is changed → the playing cue's level follows at once (the device output) and
    /// the target's meter shows it.
    func testLiveFadePreviewOnAFadeLevelEditedInItsLevelsTabIsHeardOnThePlayingTargetAndItsMeter() async throws {
        try await reopenForLivePreview()
        await aimFadeAtIntro()
        showCue(Self.intro)
        showMeters(vc.audioLevels)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let before = try await heard(Self.intro, channel: 99)
        XCTAssertGreaterThan(before.device, 0.01, "the tone is heard")
        showCue(Self.fade)
        vc.fadePreviewButton.performClick(nil)
        await assertEventually { self.store.document?.liveFadePreview == true }
        let p = vc.fadeLevels
        p.select(.master)
        type(p, "-20")
        await assertEventually { self.modelKind(Self.fade)?["levels"]?["master_db"] == .double(-20) }
        showCue(Self.intro)
        let quieter = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(Double(quieter.device / before.device), 0.1, accuracy: 0.02, "20 dB down where it is heard")
        XCTAssertEqual(Double(quieter.meter / before.meter), 0.1, accuracy: 0.02, "and on the target's meter")
        XCTAssertNotEqual(store.cueStates[Self.fade]?.state, .running, "the Fade did not run")
    }

    /// The Curve tab's Preview button, at the foot of its column, is the same switch: pressed there it is on
    /// on the Levels tab too, a level typed is heard on the playing target, and pressed off there it is off
    /// here.
    func testLiveFadePreviewSwitchedOnTheCurveTabIsOnOnTheLevelsTabAndAnEditIsHeard() async throws {
        try await reopenForLivePreview()
        await aimFadeAtIntro()
        showCue(Self.intro)
        showMeters(vc.audioLevels)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let before = try await heard(Self.intro, channel: 99)
        showCue(Self.fade)
        vc.tabView.selectTabViewItem(withIdentifier: "curve")
        vc.view.layoutSubtreeIfNeeded()
        let (curve, levels) = (vc.fadeCurvePreviewButton, vc.fadePreviewButton)
        XCTAssertFalse(curve.isHiddenOrHasHiddenAncestor, "on the Curve tab")
        XCTAssertEqual(vc.fadeSettings.side.arrangedSubviews.last, curve, "at the foot of its column")
        XCTAssertEqual(curve.frame.width, vc.fadeSettings.side.frame.width)
        func shown(_ b: NSButton) -> [String] {
            [b.title, b.accessibilityValue() as? String ?? "", b.image == nil ? "plain" : "crossed", b.toolTip ?? ""]
        }
        XCTAssertEqual(shown(curve)[1...2], ["0", "crossed"])
        XCTAssertEqual(shown(curve), shown(levels))
        curve.performClick(nil)
        await assertEventually { self.store.document?.liveFadePreview == true && curve.image == nil }
        XCTAssertEqual(shown(curve)[1], "1")
        vc.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        XCTAssertEqual(shown(levels), shown(curve), "the Levels tab shows the same")
        vc.fadeLevels.select(.master)
        type(vc.fadeLevels, "-20")
        await assertEventually { self.modelKind(Self.fade)?["levels"]?["master_db"] == .double(-20) }
        showCue(Self.intro)
        let quieter = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(Double(quieter.device / before.device), 0.1, accuracy: 0.02, "20 dB down where it is heard")
        XCTAssertNotEqual(store.cueStates[Self.fade]?.state, .running, "the Fade did not run")
        showCue(Self.fade)
        levels.performClick(nil)
        await assertEventually { self.store.document?.liveFadePreview == false && curve.image != nil }
        XCTAssertEqual(shown(curve), shown(levels))
    }

    /// #938 flow "Preview on via OSC, the operator edits a Fade cue's level in the inspector": a remote
    /// turns live fade preview on with the toggle address, the Fade's Preview button shows it on, and a
    /// level typed in the Fade's Levels tab is heard on the playing target at once, as when the menu
    /// turned it on; the Fade itself does not run.
    func testPreviewOnViaOscTheOperatorEditsAFadeLevelInTheInspectorAndTheTargetPlaysTheEditLive() async throws {
        let engine = try await TestEngine.start(osc: true)
        defer { engine.stop() }
        try await reopenForLivePreview(on: engine)
        await aimFadeAtIntro()
        showCue(Self.intro)
        showMeters(vc.audioLevels)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let before = try await heard(Self.intro, channel: 99)
        XCTAssertGreaterThan(before.device, 0.01, "the tone is heard")
        let port = try await store.listenOnOwnOscPort()
        let remote = try XCTUnwrap(OscTcpClient(port: port))
        remote.send("/toggleLiveFadePreview")
        await assertEventually("the remote turned preview on") { self.store.document?.liveFadePreview == true }
        showCue(Self.fade)
        XCTAssertEqual(vc.fadePreviewButton.accessibilityValue() as? String, "1", "the Preview button shows it on")
        let p = vc.fadeLevels
        p.select(.master)
        type(p, "-20")
        await assertEventually { self.modelKind(Self.fade)?["levels"]?["master_db"] == .double(-20) }
        showCue(Self.intro)
        let quieter = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(Double(quieter.device / before.device), 0.1, accuracy: 0.02, "20 dB down where it is heard")
        XCTAssertEqual(Double(quieter.meter / before.meter), 0.1, accuracy: 0.02, "and on the target's meter")
        XCTAssertNotEqual(store.cueStates[Self.fade]?.state, .running, "the Fade did not run")
    }

    /// Preview off → the same edit → the playing cue is unchanged; running the Fade then applies it.
    func testLiveFadePreviewOffTheSameEditLeavesThePlayingTargetAndRunningTheFadeAppliesIt() async throws {
        try await reopenForLivePreview()
        await aimFadeAtIntro()
        showCue(Self.intro)
        showMeters(vc.audioLevels)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let before = try await heard(Self.intro, channel: 99)
        showCue(Self.fade)
        let p = vc.fadeLevels
        p.select(.master)
        type(p, "-20")
        await assertEventually { self.modelKind(Self.fade)?["levels"]?["master_db"] == .double(-20) }
        showCue(Self.intro)
        let same = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(Double(same.device / before.device), 1, accuracy: 0.05, "unchanged")
        guard case .success = await store.transport(.start(cue: Self.fade)) else { return XCTFail("run the fade") }
        try await play(1.0)
        let after = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(Double(after.device / before.device), 0.1, accuracy: 0.02, "running the Fade applies it")
    }

    /// Preview on, the target is not playing → the edit is stored, nothing starts and nothing is heard.
    func testLiveFadePreviewOnAnEditWhileTheTargetIsNotPlayingIsStoredAndStartsNothing() async throws {
        try await reopenForLivePreview()
        await aimFadeAtIntro()
        showCue(Self.fade)
        vc.fadePreviewButton.performClick(nil)
        await assertEventually { self.store.document?.liveFadePreview == true }
        let p = vc.fadeLevels
        p.select(.master)
        type(p, "-20")
        await assertEventually { self.modelKind(Self.fade)?["levels"]?["master_db"] == .double(-20) }
        try await play(0.5)
        XCTAssertNotEqual(store.cueStates[Self.intro]?.state, .running, "nothing started")
        rig.wire.resetDevicePeaks()
        try await play(0.3)
        XCTAssertEqual(rig.wire.devicePeaks[Self.patch]?.first ?? 0, 0, "nothing is heard")
    }

    /// Checklist: a Fade cue targeting that cue → its Levels tab shows and edits all 128 outputs the
    /// same way.
    func testAFadeTargetingACueOnA128OutputPatchShowsAndEditsAll128Outputs() async throws {
        // The target's levels list two outputs (made before its patch grew); its file channel 1
        // goes to output 100, which the patch also sends to device output 1.
        try await reopenWithLevels(
            ofCue: 0, patchOutputs: 128, patchCrosspoints: [Self.output100ToDevice1], tone: 6
        ) { $0.set("crosspoints", .array([Self.cross(0, 99, 0)])) }
        showCue(Self.fade)
        // A short Fade that leaves its target playing and moves nothing else (the demo's takes the
        // main level to silence), so what it does on output 100 is heard.
        let nothing = JSONValue.object(["master_db": .null, "output_db": .array([]), "crosspoints": .array([])])
        let setUp: [CueProperty] = [
            .duration(0.5), .kindFields(["stop_target_when_done": .bool(false), "levels": nothing]),
        ]
        for edit in setUp {
            guard case .success = await store.send(command: .setProperty(Self.fade, edit)) else {
                return XCTFail("\(edit)")
            }
        }
        let p = vc.fadeLevels
        vc.view.layoutSubtreeIfNeeded()
        XCTAssertEqual(p.matrix.outputCount, 128, "as many outputs as the target's patch")
        XCTAssertEqual(p.faders.count, 129)
        XCTAssertNil(p.meter.superview, "a Fade's levels have no meter")
        try assertInsideTheTab(p)
        let before = try XCTUnwrap(modelKind(Self.fade)?["levels"])
        XCTAssertFalse(p.matrix.levels?.isActive(.output(99)) ?? true, "the Fade leaves output 100 alone")

        typeInBox(p, .output(99), "-20")
        await assertEventually("the engine has the level") {
            self.modelKind(Self.fade)?["levels"]?["output_db"]?.arrayValue?.count == 100
        }
        let outputDb = modelKind(Self.fade)?["levels"]?["output_db"]?.arrayValue
        XCTAssertEqual(outputDb?[99], .double(-20))
        XCTAssertEqual(outputDb?.dropLast().allSatisfy { $0 == .null }, true, "the others are left alone")
        XCTAssertEqual(p.levelField.stringValue, "-20.0")
        XCTAssertTrue(p.matrix.levels?.isActive(.output(99)) ?? false, "output 100 now fades")
        XCTAssertEqual(p.faders[100].doubleValue, -20)
        // Heard: output 100 of the playing target is silent until the Fade brings it up.
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let silent = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(silent.device, 0, accuracy: 0.0001, "output 100 is silent before the Fade")
        guard case .success = await store.transport(.start(cue: Self.fade)) else { return XCTFail("fade") }
        try await play(0.1)
        XCTAssertEqual(store.cueStates[Self.intro]?.state, .fading, "the Fade moves the target")
        try await play(0.5)
        let faded = try await heard(Self.intro, channel: 99)
        XCTAssertGreaterThan(faded.device, 0.001, "the Fade brings output 100 up, and it is heard")
        // The crosspoint of output 128 is typed as well, at the far end of the scroll.
        typeInBox(p, .cross(input: 0, output: 127), "-6")
        await assertEventually {
            self.crosspoint(self.modelKind(Self.fade)?["levels"], 0, 127)?["db"] == .double(-6)
        }

        _ = await store.undo()
        _ = await store.undo()
        await assertEventually("undo restores the levels") { self.modelKind(Self.fade)?["levels"] == before }
        XCTAssertFalse(p.matrix.levels?.isActive(.output(99)) ?? true)
    }

    /// Checklist: the cue plays → its meters show every output it has, including those above 64.
    func testACuePlayingOn128OutputsMetersEveryOutputIncludingThoseAbove64() async throws {
        try await reopenWithLevels(ofCue: 0, patchOutputs: 128, tone: 6) {
            $0.set("outputs", Self.outputs128())
            $0.set("crosspoints", .array((0..<128).map { Self.cross(0, $0, 0) }))
        }
        showCue(Self.intro)
        let p = vc.audioLevels
        showMeters(p)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        try await play(0.2)
        store.meters.tick(0)
        XCTAssertEqual(store.meters.channelCount(.cue(Self.intro)), 128, "a peak for every output")
        for o in [0, 63, 64, 99, 127] {
            XCTAssertGreaterThan(store.meters.level(.cue(Self.intro), channel: o), 0.01, "output \(o + 1) is metered")
        }
        // Output 100's bar, beside its fader, is drawn lit once scrolled into view.
        let m = p.matrix
        m.scrollToVisible(m.rect(of: .output(99)))
        let c = try XCTUnwrap(p.meter.columns)
        let bar = NSRect(x: c.first + 99 * c.step, y: 0, width: c.width, height: p.meter.bounds.height)
        XCTAssertEqual(shown(p, bar, of: p.meter).size, bar.size, "output 100's meter is in view")
        let fader = p.faders[100].frame
        XCTAssertEqual(p.board.convert(bar, from: p.meter).minX, fader.maxX, "the bar is just right of its fader")
        let column = p.board.convert(m.rect(of: .output(99)), from: m)
        let drawn = p.board.convert(bar, from: p.meter)
        XCTAssertTrue(drawn.minX >= column.minX && drawn.maxX <= column.maxX, "the bar is in output 100's column")
        let rep = try renderView(vc.view)
        XCTAssertGreaterThan(
            litPixels(rep, vc.view.convert(bar, from: p.meter), in: vc.view), 20, "output 100's bar is lit")
        // A silent output's bar is dark.
        typeInBox(p, .output(98), "-inf")
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[98]["db"] == .double(-120)
        }
        try await play(0.2)
        store.meters.reset()  // what was shown before the edit is forgotten: only new peaks count
        try await play(0.3)
        store.meters.tick(0)
        XCTAssertEqual(store.meters.level(.cue(Self.intro), channel: 98), 0, "a silenced output shows nothing")
        let dark = NSRect(x: c.first + 98 * c.step, y: 0, width: c.width, height: p.meter.bounds.height)
        let after = try renderView(vc.view)
        XCTAssertEqual(
            litPixels(after, vc.view.convert(dark, from: p.meter), in: vc.view), 0, "output 99's bar is dark")
        XCTAssertGreaterThan(litPixels(after, vc.view.convert(bar, from: p.meter), in: vc.view), 20)
    }

    /// The Mute item of `slot`'s right-click menu is ticked.
    private func muteTicked(_ p: LevelsPanel, _ slot: LevelSet.Slot) throws -> Bool {
        let box = p.matrix.rect(of: slot)
        let at = p.matrix.convert(NSPoint(x: box.midX, y: box.midY), to: nil)
        let event = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .rightMouseDown, location: at, modifierFlags: [], timestamp: 0,
                windowNumber: p.matrix.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
        return try XCTUnwrap(p.matrix.menu(for: event)?.items.first).state == .on
    }

    /// Mute chosen on output 100, which the cue's levels do not list yet (its patch grew after the
    /// cue was made): the menu shows it ticked because the mute is kept, so a level typed there
    /// later is not heard until it is unmuted; undo takes each step back (#758).
    func testMuteOnAnOutputTheCuesLevelsDoNotListIsKeptAndSilencesIt() async throws {
        try await reopenWithLevels(
            ofCue: 0, patchOutputs: 128, patchCrosspoints: [Self.output100ToDevice1], tone: 6
        ) { $0.set("crosspoints", .array([Self.cross(0, 99, 0)])) }
        showCue(Self.intro)
        let p = vc.audioLevels
        let before = try XCTUnwrap(modelKind(Self.intro)?["levels"])
        func output100() -> JSONValue? {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?.dropFirst(99).first
        }
        XCTAssertTrue(p.muteFromMenu(.output(99)), "output 100 has a Mute")
        await assertEventually("the mute is kept") { output100()?["mute"] == .bool(true) }
        XCTAssertEqual(output100()?["db"], .double(-120), "still silent")
        XCTAssertTrue(try muteTicked(p, .output(99)))
        XCTAssertEqual(p.matrix.levels?.isMuted(.output(99)), true, "the box is drawn muted")
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        typeInBox(p, .output(99), "0")
        await assertEventually { output100()?["db"] == .double(0) }
        XCTAssertEqual(output100()?["mute"], .bool(true), "typing a level keeps the mute")
        XCTAssertTrue(try muteTicked(p, .output(99)))
        let muted = try await heard(Self.intro, channel: 99)
        XCTAssertEqual(muted.device, 0, accuracy: 0.0001, "a muted output is not heard")
        XCTAssertTrue(p.muteFromMenu(.output(99)))
        await assertEventually { output100()?["mute"] == .bool(false) }
        XCTAssertFalse(try muteTicked(p, .output(99)))
        let open = try await heard(Self.intro, channel: 99)
        XCTAssertGreaterThan(open.device, 0.01, "unmuted, it is heard")
        for _ in 0..<3 { _ = await store.undo() }
        await assertEventually("undo restores the levels") { self.modelKind(Self.intro)?["levels"] == before }
        XCTAssertFalse(try muteTicked(p, .output(99)))
    }

    /// Strongly coloured pixels of `rep` (a render of `view`) inside `rect`, in `view`'s coordinates.
    private func litPixels(_ rep: NSBitmapImageRep, _ rect: NSRect, in view: NSView) -> Int {
        let scale = CGFloat(rep.pixelsWide) / view.bounds.width
        let top = view.isFlipped ? rect.minY : view.bounds.height - rect.maxY
        var lit = 0
        for py in Int(top * scale)..<Int((top + rect.height) * scale) {
            for px in Int(rect.minX * scale)..<Int(rect.maxX * scale) {
                guard let c = rep.colorAt(x: px, y: py)?.usingColorSpace(.sRGB) else { continue }
                let hi = max(c.redComponent, c.greenComponent, c.blueComponent)
                if hi - min(c.redComponent, c.greenComponent, c.blueComponent) > 0.4 { lit += 1 }
            }
        }
        return lit
    }

    /// Checklist: a narrow window → nothing is drawn outside the tab; the first columns stay
    /// reachable.
    func testANarrowWindowDrawsNothingOutsideTheTabAndTheFirstColumnsStayReachable() async throws {
        try await reopenWithLevels(ofCue: 0, patchOutputs: 128) { _ in }
        window.setContentSize(NSSize(width: 420, height: 260))
        showCue(Self.intro)
        let p = vc.audioLevels
        vc.view.layoutSubtreeIfNeeded()
        try assertInsideTheTab(p)
        let tab = try XCTUnwrap(p.scroll.superview)
        XCTAssertTrue(tab.bounds.contains(p.sideScroll.frame), "the column of buttons lies inside the tab")
        XCTAssertGreaterThan(p.scroll.contentView.bounds.width, LevelMatrixView.headW, "some boxes show")
        // The last output chosen, the tab scrolls to it; arrows walk back to the main level, and the
        // first columns come back into view.
        let m = p.matrix
        p.select(.output(127))
        m.scrollToVisible(m.rect(of: .output(127)))
        XCTAssertEqual(shown(p, m.rect(of: .output(0)), of: m).width, 0, "output 1 has scrolled out")
        window.makeFirstResponder(m)
        let left = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\u{F702}", charactersIgnoringModifiers: "\u{F702}", isARepeat: false,
                keyCode: 123))
        for _ in 0..<128 { m.keyDown(with: left) }
        XCTAssertEqual(p.selection, .master)
        XCTAssertEqual(shown(p, m.rect(of: .master), of: m).size, m.rect(of: .master).size, "the main box is in view")
        XCTAssertEqual(
            shown(p, m.rect(of: .output(0)), of: m).width, m.rect(of: .output(0)).width, "output 1 is in view")
        // Typed in, the first box takes its level.
        typeInBox(p, .output(0), "-3")
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?.first?["db"] == .double(-3)
        }
        try assertInsideTheTab(p)
        _ = try renderView(vc.view)
    }

    // MARK: Audio levels

    func testTypedMasterOutputAndCrosspointLevelsSendTheCueKind() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        type(p, "-6")
        await assertEventually { self.sent.count == 1 }
        XCTAssertEqual(lastKind?["levels"]?["master_db"], .double(-6))
        XCTAssertNil(lastKind?["media"], "the rest of the kind is not sent")
        XCTAssertNil(sent.last?.coalesce, "a typed value is a one-off edit")

        p.select(.output(1))
        type(p, "-3.5")
        await assertEventually { self.sent.count == 2 }
        XCTAssertEqual(lastKind?["levels"]?["outputs"]?.arrayValue?[1]["db"], .double(-3.5))
        XCTAssertEqual(lastKind?["levels"]?["master_db"], .double(-6), "an edit starts from the previous one")

        p.select(.cross(input: 1, output: 0))
        type(p, "-12")
        await assertEventually { self.sent.count == 3 }
        XCTAssertEqual(
            lastKind?["levels"]?["crosspoints"]?.arrayValue,
            [.object(["input": .double(1), "output": .double(0), "db": .double(-12), "mute": .bool(false)])])
        await assertEventually("the model answers") {
            self.modelKind(Self.intro)?["levels"]?["crosspoints"]?.arrayValue?.count == 1
        }
        XCTAssertEqual(p.levelField.stringValue, "-12.0")
        XCTAssertEqual(p.selection, .cross(input: 1, output: 0))
    }

    func testMuteKeepsTheLevel() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        window.layoutIfNeeded()
        XCTAssertFalse(p.muteFromMenu(.master), "the cue master has no mute")
        p.select(.cross(input: 0, output: 0))
        XCTAssertFalse(p.muteFromMenu(.cross(input: 0, output: 0)), "a route that is not listed is silent already")
        type(p, "0")
        await assertEventually { self.sent.count == 1 }
        XCTAssertTrue(p.muteFromMenu(.cross(input: 0, output: 0)))
        await assertEventually { self.sent.count == 2 }
        XCTAssertEqual(lastKind?["levels"]?["crosspoints"]?.arrayValue?.first?["mute"], .bool(true))
        XCTAssertEqual(lastKind?["levels"]?["crosspoints"]?.arrayValue?.first?["db"], .double(0))
        XCTAssertTrue(p.muteFromMenu(.output(0)))
        await assertEventually { self.sent.count == 3 }
        XCTAssertEqual(lastKind?["levels"]?["outputs"]?.arrayValue?.first?["mute"], .bool(true))
    }

    func testMinusInfinity() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        p.select(.output(0))
        type(p, "-inf")
        await assertEventually { self.sent.count == 1 }
        XCTAssertEqual(lastKind?["levels"]?["outputs"]?.arrayValue?.first?["db"], .double(-120))
        await assertEventually { p.levelField.stringValue == "-inf" }
        XCTAssertEqual(p.fader.doubleValue, LevelText.floorDb, "the fader rests at the bottom")
        type(p, "-70")
        await settle()
        XCTAssertEqual(sent.count, 1, "below the limit is -inf again: nothing to send")
        drag(p, to: [-30, LevelText.floorDb])
        await assertEventually { self.sent.count == 3 }
        XCTAssertEqual(
            lastKind?["levels"]?["outputs"]?.arrayValue?.first?["db"], .double(-120), "a fader at the bottom is -inf")
        p.select(.cross(input: 0, output: 0))
        type(p, "-6")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["crosspoints"]?.arrayValue?.count == 1 }
        type(p, "-inf")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["crosspoints"]?.arrayValue?.isEmpty == true }
    }

    /// The strip and the matrix live in the workspace's limits, not the default ones.
    func testTheLevelsFollowTheWorkspaceVolumeLimits() async throws {
        let settings = WorkspaceSettingsModel(store: store)
        let lowered = await settings.setOutputMin("-80")
        XCTAssertTrue(lowered)
        await assertEventually { self.store.model?.settings["output_min_db"]?.doubleValue == -80 }
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        p.select(.output(0))
        type(p, "-70")
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?.first?["db"] == .double(-70)
        }
        await assertEventually { p.levelField.stringValue == "-70.0" }
        XCTAssertEqual(p.fader.minValue, -80, "the fader goes down to the minimum")
        XCTAssertEqual(p.fader.doubleValue, -70, "and shows the level")
        XCTAssertEqual(p.matrix.limits.min, -80, "as does the matrix")
        drag(p, to: [-75, -80])
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?.first?["db"] == .double(-120)
        }
        // A maximum below 0 dB stops the fader there.
        let capped = await settings.setOutputMax("-6")
        XCTAssertTrue(capped)
        await assertEventually { p.fader.maxValue == -6 }
        type(p, "+6")
        await assertEventually { p.levelField.stringValue == "-6.0" }
    }

    /// Space in a playing cue's level box (the GO habit) clears the text; leaving it changes nothing.
    func testABlankLevelBoxIsNoChangeOnAPlayingCue() async throws {
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        // The cue's state reaches the store as its own message after the start's result.
        await assertEventually("the cue is running") { self.store.cueStates[Self.intro]?.state == .running }
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        p.select(.master)
        vc.tabView.selectTabViewItem(withIdentifier: "levels")
        window.makeKeyAndOrderFront(nil)
        p.beginTyping(p.selection)  // the box opens for typing
        let editor = try XCTUnwrap(p.levelField.currentEditor())
        editor.selectAll(nil)
        window.sendEvent(
            try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: " ",
                    charactersIgnoringModifiers: " ", isARepeat: false, keyCode: 49)))
        XCTAssertEqual(p.levelField.currentEditor()?.string, " ", "the key reached the box")
        let before = sent.count
        window.makeFirstResponder(nil)
        await settle()
        XCTAssertEqual(sent.count, before, "a blank sends nothing")
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["master_db"], .double(0))
        XCTAssertEqual(p.levelField.stringValue, "0.0", "the box shows the level again")
        XCTAssertEqual(store.cueStates[Self.intro]?.state, .running)
    }

    /// Emptied is -inf, as in QLab (manual p. 204).
    func testAnEmptiedLevelBoxIsSilence() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        p.select(.master)
        type(p, "")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-120) }
        await assertEventually { p.levelField.stringValue == "-inf" }
    }

    func testFaderDragIsOneUndoStep() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        drag(p, to: [-1, -2, -3, -4, -5])
        await assertEventually { self.sent.count == 5 }
        let keys = Set(sent.map { $0.coalesce })
        XCTAssertEqual(keys.count, 1, "one key for the whole gesture")
        let key = try XCTUnwrap(keys.first ?? nil)
        XCTAssertTrue(
            key.contains(InspectorViewController.launchToken),
            "a counter alone repeats across clients and launches: \(key)")
        XCTAssertTrue(sent.allSatisfy { kindOf($0.command) != nil })
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-5) }

        drag(p, to: [-8])
        await assertEventually { self.sent.count == 6 }
        XCTAssertNotEqual(sent[5].coalesce, sent[0].coalesce, "a new gesture has its own key")

        // The engine merges edits with one key: two undo steps, not six.
        _ = await store.undo()
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-5) }
        _ = await store.undo()
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(0) }
        // Its own message, after the model's.
        await assertEventually { self.store.document?.canUndo == false }
    }

    func testMatrixDragIsOneGesture() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        p.select(.cross(input: 0, output: 1))
        for (n, db) in [-20.0, -10, -5].enumerated() {
            p.matrix.onDrag?(.cross(input: 0, output: 1), db, n == 0)
        }
        p.matrix.onDragEnd?()
        await assertEventually { self.sent.count == 3 }
        XCTAssertEqual(Set(sent.map { $0.coalesce }).count, 1)
        XCTAssertNotNil(sent.first?.coalesce)
    }

    func testADragDoesNotEditARowTheMatrixNoLongerHas() throws {
        vc.setSelection([Self.intro])
        let m = vc.audioLevels.matrix
        m.resize(inputs: 6, outputs: 2)
        var edited = false
        m.onDrag = { _, _, _ in edited = true }
        func event(_ type: NSEvent.EventType, _ p: NSPoint) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: m.convert(p, to: nil), modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        let cell = m.rect(of: .cross(input: 4, output: 0))
        m.mouseDown(with: try event(.leftMouseDown, NSPoint(x: cell.midX, y: cell.midY)))
        m.resize(inputs: 1, outputs: 2)
        m.mouseDragged(with: try event(.leftMouseDragged, NSPoint(x: cell.midX, y: cell.midY - 30)))
        XCTAssertFalse(edited, "the row was removed under the mouse")
    }

    // MARK: Faders, value boxes, curve and fade mode

    func testEachOutputHasAFaderOverItsValueBoxAndMovingOneSetsThatOutput() async throws {
        showCue(Self.intro)
        window.layoutIfNeeded()
        let p = vc.audioLevels
        let outputs = p.matrix.outputCount
        XCTAssertGreaterThanOrEqual(outputs, 2)
        XCTAssertEqual(p.faders.count, outputs + 1, "the main level and one per cue output")
        for (n, f) in p.faders.enumerated() {
            let box = p.board.convert(p.matrix.rect(of: n == 0 ? .master : .output(n - 1)), from: p.matrix)
            XCTAssertTrue(f.isVertical)
            XCTAssertEqual(f.frame.midX, box.midX, accuracy: 0.5, "fader \(n) is over its box")
            XCTAssertLessThanOrEqual(f.frame.maxY, box.minY, "and above it")
            XCTAssertGreaterThanOrEqual(f.frame.height, LevelsPanel.minFaderHeight)
            XCTAssertFalse(f.isHiddenOrHasHiddenAncestor)
        }
        let second = p.faders[2]
        second.onGestureBegin?()
        second.doubleValue = -12
        fire(second)
        second.onGestureEnd?()
        XCTAssertEqual(p.selection, .output(1), "the level it moves is the chosen one")
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[1]["db"] == .double(-12)
        }
        XCTAssertEqual(
            modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[0]["db"], .double(0), "the others stay")
    }

    func testAValueBoxIsTypedInAfterADoubleClickAndTheFieldGoesWhenTypingEnds() async throws {
        showCue(Self.intro)
        window.layoutIfNeeded()
        let p = vc.audioLevels
        XCTAssertTrue(p.levelField.isHidden, "no field until a box is opened")
        let box = p.matrix.rect(of: .output(0))
        let doubleClick = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: p.matrix.convert(NSPoint(x: box.midX, y: box.midY), to: nil),
                modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber, context: nil, eventNumber: 0,
                clickCount: 2, pressure: 1))
        p.matrix.mouseDown(with: doubleClick)
        XCTAssertFalse(p.levelField.isHidden)
        XCTAssertEqual(p.levelField.frame.midX, p.board.convert(box, from: p.matrix).midX, accuracy: 1, "over that box")
        XCTAssertTrue(window.firstResponder === p.levelField.currentEditor())
        try typeInto(p.levelField, "-9")
        try press(returnKey, in: p.levelField)
        XCTAssertTrue(p.levelField.isHidden)
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?[0]["db"] == .double(-9)
        }
    }

    func testSetDefaultLevelsPutsANewCuesLevelsBack() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        fire(p.silentButton)
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(LevelText.silence) }
        fire(p.defaultButton)
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(0) }
        let levels = modelKind(Self.intro)?["levels"]
        XCTAssertEqual(levels?["outputs"]?.arrayValue?.map { $0["db"] }, [.double(0), .double(0)])
        let routes = (levels?["crosspoints"]?.arrayValue ?? []).map {
            [$0["input"]?.doubleValue, $0["output"]?.doubleValue, $0["db"]?.doubleValue]
        }
        XCTAssertEqual(routes, [[0, 0, 0], [1, 1, 0]], "file channel n to cue output n")
    }

    func testAFadesModeIsChosenOnItsLevelsTabAndStored() async throws {
        showCue(Self.fade)
        window.layoutIfNeeded()
        let popup = vc.fadeSettings.modePopup
        XCTAssertFalse(popup.isHiddenOrHasHiddenAncestor, "on the Levels tab")
        XCTAssertEqual(popup.titleOfSelectedItem, loc("fade.mode.absolute"), "absolute until chosen otherwise")
        popup.selectItem(at: 1)
        fire(popup)
        await assertEventually { self.modelKind(Self.fade)?["mode"] == .string("relative") }
        vc.setSelection([Self.intro])
        showCue(Self.fade)
        XCTAssertEqual(popup.titleOfSelectedItem, loc("fade.mode.relative"))
    }

    /// Fade, Curve tab: the shape and level scale (audio domain) the cue has are shown, each edit
    /// reaches the engine's model, and a drag on a custom curve's graph adds a point there that both
    /// graphs draw through (the falling one mirrored while the lock is on), sent as one drag.
    func testTheCurveTabShowsTheChosenShapeAndAudioDomainAndAnEditReachesTheEngine() async throws {
        vc.setSelection([Self.fade])
        vc.tabView.selectTabViewItem(withIdentifier: "curve")
        window.layoutIfNeeded()
        let s = vc.fadeSettings
        XCTAssertFalse(s.risingView.isHiddenOrHasHiddenAncestor)
        XCTAssertGreaterThan(s.risingView.frame.width, 100)
        XCTAssertEqual(s.risingView.frame.width, s.fallingView.frame.width, accuracy: 1)
        let gutter = try XCTUnwrap(s.lockButton.superview)
        XCTAssertLessThan(s.risingView.frame.maxX, gutter.frame.minX + 1, "the lock between the graphs")
        XCTAssertLessThan(gutter.frame.maxX, s.fallingView.frame.minX + 1)
        // The demo's Fade was saved as an equal-power fade: parametric at 1, in amplitude.
        XCTAssertEqual(s.curvePopup.titleOfSelectedItem, loc("fade.shape.parametric"))
        XCTAssertEqual(s.domainPopup.titleOfSelectedItem, loc("fade.domain.linear"))
        XCTAssertFalse(s.intensityField.isHiddenOrHasHiddenAncestor, "a parametric curve's strength")
        XCTAssertEqual(s.intensityField.stringValue, "1")
        XCTAssertTrue(s.resetButton.isHidden, "no points to reset")
        XCTAssertEqual(s.risingView.value(at: 0.5), sin(Double.pi / 4), accuracy: 1e-9)
        XCTAssertEqual(s.fallingView.value(at: 0.25), s.risingView.value(at: 0.75), accuracy: 1e-9)
        XCTAssertEqual(s.risingView.duration, modelKind(Self.fade)?["duration"]?.doubleValue)

        s.domainPopup.selectItem(at: try XCTUnwrap(FadeCurveSpec.Domain.allCases.firstIndex(of: .decibel)))
        fire(s.domainPopup)
        await assertEventually { self.modelKind(Self.fade)?["curve"]?["audio_domain"] == .string("decibel") }
        s.curvePopup.selectItem(at: try XCTUnwrap(FadeCurveSpec.Kind.allCases.firstIndex(of: .custom)))
        fire(s.curvePopup)
        await assertEventually {
            self.modelKind(Self.fade)?["curve"]?["rising"]?["type"] == .string("custom")
                && self.modelKind(Self.fade)?["curve"]?["falling"]?["type"] == .string("custom")
        }
        XCTAssertTrue(s.intensityField.isHiddenOrHasHiddenAncestor)
        XCTAssertFalse(s.resetButton.isHiddenOrHasHiddenAncestor)
        XCTAssertTrue(s.risingView.isEditable)

        // A press half way along, dragged up to three quarters of the height, then released.
        let r = s.risingView
        let before = sent.count
        r.press(at: r.location(FadeCurveSpec.Point(t: 0.5, v: 0.5)))
        r.drag(to: r.location(FadeCurveSpec.Point(t: 0.5, v: 0.6)))
        r.drag(to: r.location(FadeCurveSpec.Point(t: 0.5, v: 0.75)))
        r.release()
        await assertEventually { self.sent.count == before + 3 }
        let keys = Set(sent.suffix(3).map(\.coalesce))
        XCTAssertEqual(keys.count, 1, "one drag, one undo step")
        XCTAssertNotNil(keys.first ?? nil)
        await assertEventually("the engine has the point") {
            let p = self.modelKind(Self.fade)?["curve"]?["rising"]?["points"]?.arrayValue?.first
            return p?["t"]?.doubleValue.map { abs($0 - 0.5) < 0.01 } == true
                && p?["v"]?.doubleValue.map { abs($0 - 0.75) < 0.01 } == true
        }
        let falling = modelKind(Self.fade)?["curve"]?["falling"]?["points"]?.arrayValue?.first
        XCTAssertEqual(falling?["t"]?.doubleValue ?? 0, 0.5, accuracy: 0.01, "mirrored onto the falling curve")
        // QLab's smooth curve near its one point: half way between the point and the line's ends.
        XCTAssertEqual(r.value(at: 0.5), 0.625, accuracy: 0.01, "drawn near the point, as QLab's")
        XCTAssertEqual(s.fallingView.value(at: 0.5), 0.625, accuracy: 0.01)

        // Delete removes the chosen point; Reset Curve clears the rest.
        r.press(at: r.location(FadeCurveSpec.Point(t: 0.2, v: 0.4)))
        r.release()
        await assertEventually { self.modelKind(Self.fade)?["curve"]?["rising"]?["points"]?.arrayValue?.count == 2 }
        XCTAssertTrue(r.removeChosen())
        await assertEventually { self.modelKind(Self.fade)?["curve"]?["rising"]?["points"]?.arrayValue?.count == 1 }
        fire(s.resetButton)
        await assertEventually { self.modelKind(Self.fade)?["curve"]?["rising"]?["points"]?.arrayValue == [] }

        // And it is drawn: a yellow line from the bottom left to the top right of the rising graph.
        let rep = try renderView(s.risingView)
        func yellow(_ x: Int, _ y: Int) -> Bool {
            guard let c = rep.colorAt(x: x, y: y) else { return false }
            return c.redComponent > 0.8 && c.greenComponent > 0.6 && c.blueComponent < 0.4
        }
        let left = (0..<rep.pixelsHigh).filter { yellow(3, $0) }
        let right = (0..<rep.pixelsHigh).filter { yellow(rep.pixelsWide - 4, $0) }
        XCTAssertGreaterThan(try XCTUnwrap(left.min()), rep.pixelsHigh * 3 / 4, "low at the start")
        XCTAssertLessThan(try XCTUnwrap(right.max()), rep.pixelsHigh / 4, "high at the end")
    }

    /// The point Delete removes stays the one the operator chose when the points are replaced from
    /// outside the graph (an undo puts a point back before it).
    func testDeleteRemovesTheChosenPointAfterTheCurveChangesUnderIt() {
        let view = FadeCurveView(rising: true)
        view.frame = NSRect(x: 0, y: 0, width: 400, height: 200)
        let a = FadeCurveSpec.Point(t: 0.2, v: 0.4)
        let b = FadeCurveSpec.Point(t: 0.5, v: 0.75)
        view.shape = FadeCurveSpec.Shape(kind: .custom, parameter: 1, points: [a, b])
        view.isEditable = true
        view.press(at: view.location(b))
        view.release()
        let before = FadeCurveSpec.Point(t: 0.1, v: 0.3)
        view.shape = FadeCurveSpec.Shape(kind: .custom, parameter: 1, points: [before, a, b])
        XCTAssertTrue(view.removeChosen())
        XCTAssertEqual(view.shape.points.map(\.t), [0.1, 0.2], "the chosen point went, not the one now at its index")
    }

    /// The graphs draw the engine's shapes (`fade_curve.rs`): the S-curve, the parametric curve, and
    /// a custom curve as QLab 5 draws it, near its points rather than through them.
    func testTheCurveGraphsDrawTheEnginesShapes() {
        typealias S = FadeCurveSpec
        XCTAssertEqual(S.drawn(S.Shape(), rising: true, at: 0.25), (1 - cos(0.25 * .pi)) / 2, accuracy: 1e-12)
        XCTAssertEqual(
            S.drawn(S.Shape(kind: .parametric, parameter: 2), rising: true, at: 0.3),
            S.drawn(S.Shape(), rising: true, at: 0.3), accuracy: 1e-12)
        // One point: a quadratic Bezier from end to end with the point its control.
        let one = S.Shape(kind: .custom, points: [.init(t: 0.5, v: 0.8)])
        XCTAssertEqual(S.drawn(one, rising: true, at: 0.5), 0.65, accuracy: 1e-12)
        // Two points: through the midpoint between them, not through either.
        let two = S.Shape(kind: .custom, points: [.init(t: 0.25, v: 0.3), .init(t: 0.6, v: 0.1)])
        XCTAssertEqual(S.drawn(two, rising: false, at: 0.425), 0.2, accuracy: 1e-12)
        XCTAssertGreaterThan(abs(S.drawn(two, rising: false, at: 0.25) - 0.3), 0.01)
        // The heights QLab 5.6.5 draws for these points, as the engine's test reads them.
        let custom = S.Shape(
            kind: .custom, points: [.init(t: 0.2, v: 0.5), .init(t: 0.5, v: 0.3), .init(t: 0.8, v: 0.9)])
        for (t, v) in [(0.1005, 0.2196), (0.3499, 0.3998), (0.5, 0.3998), (0.6501, 0.6002), (0.8995, 0.935)] {
            XCTAssertEqual(S.drawn(custom, rising: true, at: t), v, accuracy: 0.002, "at \(t)")
        }
        let view = FadeCurveView(rising: true)
        view.shape = custom
        XCTAssertEqual(view.value(at: 0.1005), S.drawn(custom, rising: true, at: 0.1005), "the graph draws it")
        let straight = S.Shape(kind: .linear, points: [.init(t: 0.5, v: 0.2)])
        XCTAssertEqual(S.drawn(straight, rising: false, at: 0.25), 0.6, accuracy: 1e-12)
        let mirrored = S.mirrored([.init(t: 0.2, v: 0.3), .init(t: 0.7, v: 0.9)])
        XCTAssertEqual(mirrored.map(\.v), [0.9, 0.3], "time reversed, same heights")
        XCTAssertEqual(mirrored[0].t, 0.3, accuracy: 1e-12)
        XCTAssertEqual(mirrored[1].t, 0.8, accuracy: 1e-12)
        let spec = FadeCurveSpec(json: .object(["audio_domain": .string("decibel"), "rising": custom.json]))
        XCTAssertEqual(spec.domain, .decibel)
        XCTAssertEqual(FadeCurveSpec(json: spec.json), spec, "read back as written")
        XCTAssertEqual(FadeCurveSpec(json: .string("linear")), FadeCurveSpec(), "anything else is the default")
    }

    func testMatrixHitTesting() {
        vc.setSelection([Self.intro])
        let m = vc.audioLevels.matrix
        // The value boxes are the top row, their names under them, then the crosspoint rows.
        let row1 = LevelMatrixView.crossTop + LevelMatrixView.cellH * 0.5
        XCTAssertEqual(m.slot(at: NSPoint(x: LevelMatrixView.headW + 5, y: row1)), .cross(input: 0, output: 0))
        XCTAssertEqual(m.slot(at: NSPoint(x: 5, y: 5)), .master)
        XCTAssertEqual(m.slot(at: NSPoint(x: LevelMatrixView.headW + LevelMatrixView.cellW + 5, y: 5)), .output(1))
        XCTAssertNil(m.slot(at: NSPoint(x: 5, y: row1)), "a row label")
        XCTAssertNil(m.slot(at: NSPoint(x: 5000, y: 5)))
        XCTAssertNil(m.slot(at: NSPoint(x: LevelMatrixView.headW + 5, y: LevelMatrixView.cellH + 5)), "the names")
        let caption = LevelMatrixView.captionTop + LevelMatrixView.captionH / 2
        XCTAssertNil(m.slot(at: NSPoint(x: LevelMatrixView.headW + 5, y: caption)), "the captions over the grid")
        XCTAssertGreaterThan(LevelMatrixView.captionGap, 0, "a gap between the output names and the captions")
        XCTAssertEqual(
            LevelMatrixView.captionTop, LevelMatrixView.cellH + LevelMatrixView.headerH + LevelMatrixView.captionGap)
    }

    func testGangedOutputsMoveTogether() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        for o in 0..<2 {
            p.assignGang(o == 0 ? "A" : "a", to: .output(o))
            await assertEventually { self.sent.count == o + 1 }
        }
        XCTAssertEqual(lastKind?["levels"]?["gangs"], .array([.array([.double(0), .double(1)])]))
        type(p, "-6")
        await assertEventually { self.sent.count == 3 }
        let outputs = lastKind?["levels"]?["outputs"]?.arrayValue
        XCTAssertEqual(outputs?.map { $0["db"] }, [.double(-6), .double(-6)])
    }

    func testSetAllSilent() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        fire(p.silentButton)
        await assertEventually { self.sent.count == 1 }
        let levels = lastKind?["levels"]
        XCTAssertEqual(levels?["master_db"], .double(-120))
        XCTAssertEqual(levels?["outputs"]?.arrayValue?.map { $0["db"] }, [.double(-120), .double(-120)])
    }

    func testModelChangeFromElsewhereShowsInTheMatrix() async throws {
        vc.setSelection([Self.intro])
        let cue = try XCTUnwrap(store.model?.cue(Self.intro)).raw
        var set = try XCTUnwrap(LevelSet(kind: cue["kind"] ?? .null))
        set.set(.master, db: -9)
        set.set(.cross(input: 1, output: 1), db: -4)
        let levels = try XCTUnwrap(set.json(into: cue["kind"] ?? .null)["levels"])
        // Another client of the same workspace (another window, a second Mac) sets them.
        let other = Rig(engine: rig.testEngine, workspace: rig.doc)
        let connected = await other.connect()
        XCTAssertTrue(connected)
        guard case .success = await other.store.send(command: .setProperty(Self.intro, .kindFields(["levels": levels])))
        else { return XCTFail("the other client's edit") }
        await assertEventually { self.vc.audioLevels.levelField.stringValue == "-9.0" }
        XCTAssertEqual(vc.audioLevels.levels?.db(.cross(input: 1, output: 1)), -4)
        other.client.stop()
    }

    func testLockedInShowMode() async throws {
        vc.setSelection([Self.intro])
        vc.isLocked = true
        let p = vc.audioLevels
        for c in [p.levelField, p.fader, p.gangsButton, p.clearMutesButton, p.silentButton] as [NSControl] {
            XCTAssertFalse(c.isEnabled)
        }
        window.layoutIfNeeded()
        XCTAssertFalse(p.muteFromMenu(.output(0)), "no mute menu in Show Mode")
        type(p, "-6")
        drag(p, to: [-3])
        p.matrix.onDrag?(.master, -3, true)
        fire(p.silentButton)
        await settle()
        XCTAssertTrue(sent.isEmpty, "nothing reaches the engine in Show Mode")
        XCTAssertEqual(p.levelField.stringValue, "0.0", "the shown level is the model's")
        vc.isLocked = false
        XCTAssertTrue(p.levelField.isEnabled)
    }

    // MARK: Fade cue

    func testFadeTabShowsTheFadeSettings() {
        vc.setSelection([Self.fade])
        let f = vc.fadeSettings
        XCTAssertEqual(f.durationField.stringValue, "00:05.000")
        XCTAssertEqual(f.curvePopup.indexOfSelectedItem, FadeCurveSpec.Kind.allCases.firstIndex(of: .parametric))
        XCTAssertEqual(f.domainPopup.indexOfSelectedItem, FadeCurveSpec.Domain.allCases.firstIndex(of: .linear))
        XCTAssertEqual(f.stopCheck.state, .on)
        XCTAssertEqual(vc.fadeLevels.matrix.outputCount, 2, "the target Intro has two cue outputs")
        XCTAssertTrue(vc.fadeLevels.canSetFromTarget)
    }

    func testFadeDurationCurveAndStopSendTheKind() async throws {
        vc.setSelection([Self.fade])
        let f = vc.fadeSettings
        f.durationField.stringValue = "0:02.5"
        endEditing(f.durationField, f)
        await assertEventually { self.sent.count == 1 }
        // The duration has its own property: the rest of the kind is not resent.
        XCTAssertEqual(sent.last?.command["property"]?["type"], .string("duration"))
        XCTAssertEqual(sent.last?.command["property"]?["value"], .double(2.5))
        XCTAssertEqual(f.durationField.stringValue, "00:02.500")

        for (i, shape) in FadeCurveSpec.Kind.allCases.enumerated() {
            f.curvePopup.selectItem(at: i)
            fire(f.curvePopup)
            await assertEventually { self.lastKind?["curve"]?["rising"]?["type"] == .string(shape.rawValue) }
        }
        f.stopCheck.state = .off
        fire(f.stopCheck)
        await assertEventually { self.lastKind?["stop_target_when_done"] == .bool(false) }
        await assertEventually("the model answers") {
            self.modelKind(Self.fade)?["stop_target_when_done"] == .bool(false)
        }
        XCTAssertEqual(modelKind(Self.fade)?["duration"], .double(2.5), "no edit lost the one before it")
    }

    /// The stop box is on a Fade's Levels tab too, at the foot of its first column, and is the same
    /// setting as the Curve tab's: unticking one unticks the other, and Show Mode locks it.
    func testTheFadeLevelsTabHasTheStopTargetBoxAndItIsTheCurveTabsSetting() async throws {
        vc.setSelection([Self.fade])
        let f = vc.fadeSettings
        let levelsBox = f.levelsStopCheck
        XCTAssertTrue(levelsBox.isDescendant(of: vc.fadeLevels.view), "on the Levels tab")
        XCTAssertFalse(levelsBox.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(levelsBox.title, f.stopCheck.title)
        XCTAssertEqual(levelsBox.state, .on, "the fixture's fade stops its target")
        XCTAssertTrue(levelsBox.isEnabled)

        levelsBox.state = .off
        fire(levelsBox)
        await assertEventually("the model answers") {
            self.modelKind(Self.fade)?["stop_target_when_done"] == .bool(false)
        }
        XCTAssertEqual(levelsBox.state, .off)
        XCTAssertEqual(f.stopCheck.state, .off, "the Curve tab's box shows the same setting")

        f.stopCheck.state = .on
        fire(f.stopCheck)
        await assertEventually("ticked from the Curve tab") {
            self.modelKind(Self.fade)?["stop_target_when_done"] == .bool(true)
        }
        XCTAssertEqual(levelsBox.state, .on)

        vc.isLocked = true
        XCTAssertFalse(levelsBox.isEnabled, "Show Mode locks it")
        vc.isLocked = false
        XCTAssertTrue(levelsBox.isEnabled)
    }

    /// Flow "Fade cues fade the rate" (the app's part): a Fade aimed at an Audio cue has an Audio FX tab with a
    /// rate box and its value, off and 1 at first, and the stop box at its foot; ticking it and typing 2 sends
    /// the rate the fade goes to; a GO fades the playing cue's rate from 1 up to 2, which the app reads from
    /// its progress; a bad value is refused; Show Mode locks the row.
    func testFadeCuesFadeTheRate() async throws {
        vc.setSelection([Self.fade])
        vc.tabView.selectTabViewItem(withIdentifier: "fadeAudioFx")
        let p = vc.fadeRate
        XCTAssertFalse(p.rateCheck.isHiddenOrHasHiddenAncestor, "the rate row is on the tab")
        XCTAssertEqual(p.rateCheck.state, .off)
        XCTAssertEqual(p.rateField.stringValue, "1")
        XCTAssertTrue(p.rateField.isEnabled, "the value can be set before the box is ticked")
        XCTAssertFalse(vc.fadeSettings.fxStopCheck.isHiddenOrHasHiddenAncestor, "the stop box at the foot")
        XCTAssertEqual(vc.fadeSettings.fxStopCheck.state, vc.fadeSettings.stopCheck.state)

        p.rateCheck.state = .on
        fire(p.rateCheck)
        XCTAssertEqual(p.rateCheck.state, .on, "ticked as clicked, before the engine answers")
        await assertEventually("the box in the engine") { self.modelKind(Self.fade)?["rate"]?["on"] == .bool(true) }
        XCTAssertEqual(p.rateCheck.state, .on, "and after")
        p.rateField.stringValue = "2"
        endEditing(p.rateField, p.rate)
        await assertEventually("the rate to fade to") { self.modelKind(Self.fade)?["rate"]?["to"]?.doubleValue == 2 }
        XCTAssertEqual(modelKind(Self.fade)?["rate"]?["on"], .bool(true), "the box kept")
        let sentBefore = sent.count
        for bad in ["0", "-1", "abc"] {
            vc.messageLabel.stringValue = ""
            p.rateField.stringValue = bad
            endEditing(p.rateField, p.rate)
            XCTAssertEqual(vc.messageLabel.stringValue, loc("timeLoops.invalid.rate"), bad)
            XCTAssertEqual(p.rateField.stringValue, "2", "put back after '\(bad)'")
        }
        XCTAssertEqual(sent.count, sentBefore, "nothing sent for them")

        // The Fade (5 s) speeds the playing cue up; the app reads the rising rate from its progress.
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        try await rig.advance(0.5)
        await assertEventually("read at 1") { abs(self.store.playRate(Self.intro) - 1) < 0.01 }
        guard case .success = await store.transport(.start(cue: Self.fade)) else { return XCTFail("fade") }
        var seen: [Double] = []
        for _ in 0..<12 {
            try await rig.advance(0.5)
            seen.append(store.playRate(Self.intro))
        }
        XCTAssertEqual(seen.last ?? 0, 2, accuracy: 0.02, "at 2 once the fade ends: \(seen)")
        XCTAssertTrue(seen.contains { $0 > 1.1 && $0 < 1.9 }, "it rose through the values between: \(seen)")
        XCTAssertEqual(seen, seen.sorted(), "it only rose: \(seen)")

        vc.isLocked = true
        XCTAssertFalse(p.rateCheck.isEnabled, "Show Mode locks the box")
        XCTAssertFalse(p.rateField.isEnabled)
        XCTAssertFalse(vc.fadeSettings.fxStopCheck.isEnabled)
        vc.isLocked = false
        XCTAssertTrue(p.rateField.isEnabled)
    }

    /// A Fade aimed at no cue yet has the Audio FX tab with no rate row (only its target says it plays at a
    /// rate); aimed at an Audio cue again, the row is back. A Video target's row is in VideoSoundTests.
    func testAFadesAudioFxTabNamesNoRateUntilItHasATarget() async throws {
        guard case .success = await store.send(command: .setProperty(Self.fade, .target(nil)))
        else { return XCTFail("untarget") }
        vc.setSelection([Self.fade])
        await assertEventually { self.tabs().contains("fadeAudioFx") && self.tabs().contains("fadeGeometry") }
        vc.tabView.selectTabViewItem(withIdentifier: "fadeAudioFx")
        XCTAssertTrue(vc.fadeRate.rateCheck.isHiddenOrHasHiddenAncestor, "no rate without a target")
        XCTAssertFalse(vc.fadeRate.note.isHiddenOrHasHiddenAncestor)
        guard case .success = await store.send(command: .setProperty(Self.fade, .target(Self.intro)))
        else { return XCTFail("retarget") }
        await assertEventually("the rate row for an Audio target") {
            !self.vc.fadeRate.rateCheck.isHiddenOrHasHiddenAncestor
        }
    }

    /// An edit made before the engine answered the one before it keeps that one (the answer, arriving
    /// late, also must not undo it on screen).
    func testQuickEditsOfOneKindKeepEachOther() async throws {
        vc.setSelection([Self.fade])
        let f = vc.fadeSettings
        f.durationField.stringValue = "2.5"
        endEditing(f.durationField, f)
        f.curvePopup.selectItem(at: 1)
        fire(f.curvePopup)
        type(vc.fadeLevels, "-20")  // the master, with the two edits before it unanswered
        await assertEventually { self.sent.count == 3 }
        XCTAssertEqual(Set(lastKind?.objectValue?.keys.map { $0 } ?? []), ["levels"])
        XCTAssertEqual(lastKind?["levels"]?["master_db"], .double(-20))
        await assertEventually("all answered") { self.modelKind(Self.fade)?["levels"]?["master_db"] == .double(-20) }
        XCTAssertEqual(modelKind(Self.fade)?["duration"], .double(2.5))
        XCTAssertEqual(modelKind(Self.fade)?["curve"]?["rising"]?["type"], .string("custom"))
        XCTAssertEqual(vc.fadeSettings.curvePopup.indexOfSelectedItem, 1)
        await assertEventually("nothing left pending") { self.vc.pendingKinds.isEmpty }
    }

    /// #457: another client changes the cue's kind and the engine has done it before this app's copy
    /// has heard (nothing is awaited between the two). The curve edit names only the curve, so the
    /// other client's field survives; sending the whole kind put the old value back.
    func testAKindEditFromAnotherClientBeforeTheAnswerIsKept() async throws {
        vc.setSelection([Self.fade])
        let other = Rig(engine: rig.testEngine, workspace: rig.doc)
        let connected = await other.connect()
        XCTAssertTrue(connected)
        // Sent, not awaited: the engine applies it before this app's copy has heard of it.
        let edit = Task {
            await other.store.send(
                command: .setProperty(Self.fade, .kindFields(["stop_target_when_done": .bool(false)])))
        }
        XCTAssertEqual(modelKind(Self.fade)?["stop_target_when_done"], .bool(true), "this app has not heard yet")
        let f = vc.fadeSettings
        f.curvePopup.selectItem(at: 1)
        fire(f.curvePopup)
        await assertEventually { self.sent.count == 1 }
        XCTAssertEqual(Set(lastKindFields?.keys.map { $0 } ?? []), ["curve"], "only the edited field is sent")
        guard case .success = await edit.value else { return XCTFail("the other client's edit") }
        await assertEventually("both edits are in the model") {
            let kind = self.modelKind(Self.fade)
            return kind?["curve"]?["rising"]?["type"] == .string(FadeCurveSpec.Kind.allCases[1].rawValue)
                && kind?["stop_target_when_done"] == .bool(false)
        }
        await assertEventually("nothing left pending") { self.vc.pendingKinds.isEmpty }
        XCTAssertEqual(f.stopCheck.state, .off, "the panel shows the other client's edit, not the stale overlay")
        other.client.stop()
    }

    func testFadeInvalidDurationIsRefusedLocally() async throws {
        vc.setSelection([Self.fade])
        let f = vc.fadeSettings
        f.durationField.stringValue = "soon"
        endEditing(f.durationField, f)
        await settle()
        XCTAssertTrue(sent.isEmpty)
        XCTAssertEqual(f.durationField.stringValue, "00:05.000")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.time"))
    }

    func testFadeTargetLevelsActivateAndDeactivate() async throws {
        vc.setSelection([Self.fade])
        let p = vc.fadeLevels
        p.select(.output(1))
        XCTAssertEqual(p.activeCheck.state, .off, "the fixture fades the master only")
        type(p, "-20")
        await assertEventually { self.sent.count == 1 }
        XCTAssertEqual(lastKind?["levels"]?["output_db"], .array([.null, .double(-20)]))
        XCTAssertEqual(p.activeCheck.state, .on)

        p.select(.cross(input: 0, output: 1))
        p.activeCheck.state = .on
        fire(p.activeCheck)
        await assertEventually { self.sent.count == 2 }
        XCTAssertEqual(
            lastKind?["levels"]?["crosspoints"]?.arrayValue,
            [.object(["input": .double(0), "output": .double(1), "db": .double(-120)])], "activated at -inf, as in QLab"
        )

        p.select(.master)
        p.activeCheck.state = .off
        fire(p.activeCheck)
        await assertEventually { self.sent.count == 3 }
        XCTAssertEqual(lastKind?["levels"]?["master_db"], .null)
        XCTAssertNil(lastKind?["duration"], "a levels edit does not send the fade's settings")
        XCTAssertEqual(modelKind(Self.fade)?["duration"], .double(5), "and they stay")
    }

    func testFadeSetLevelsFromTarget() async throws {
        vc.setSelection([Self.intro])
        type(vc.audioLevels, "-4")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-4) }
        vc.setSelection([Self.fade])
        let p = vc.fadeLevels
        fire(p.fromTargetButton)
        await assertEventually { self.sent.count == 2 }
        let levels = lastKind?["levels"]
        XCTAssertEqual(levels?["master_db"], .double(-4))
        XCTAssertEqual(levels?["output_db"], .array([.double(0), .double(0)]))
    }

    private func toolsItem(_ key: String) throws -> NSMenuItem {
        let tools = try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.tools") })
        return try XCTUnwrap(tools.items.first { $0.title == loc(key) })
    }

    /// Flow "Set audio levels from target, from the Tools menu": the item has its key; with a Fade of an
    /// Audio cue selected the Fade's levels take the target's with no sheet; it is off for anything else
    /// and in Show Mode's lock.
    func testTakeLevelsFromTargetIsAToolsItemThatAppliesToAFadeOfASoundCue() async throws {
        let item = try toolsItem("menu.tools.takeLevels")
        XCTAssertEqual(item.keyEquivalent, "t")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command, .shift])
        vc.setSelection([Self.intro])
        type(vc.audioLevels, "-4")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-4) }
        XCTAssertFalse(vc.canSetFadeLevelsFromTarget, "an Audio cue is not a Fade")
        vc.setSelection([Self.fade])
        XCTAssertTrue(vc.canSetFadeLevelsFromTarget)
        let before = sent.count
        vc.setFadeLevelsFromTarget()
        await assertEventually { self.sent.count == before + 1 }
        XCTAssertEqual(lastKind?["levels"]?["master_db"], .double(-4))
        vc.isLocked = true
        XCTAssertFalse(vc.canSetFadeLevelsFromTarget, "Show Mode locks it")
    }

    /// Flows "Routed mark on the Levels tab title" and "Routed mark is drawn in a narrow inspector": a
    /// crosspoint raised from silence marks the title, the default diagonal at 0 dB included; putting every
    /// one back to silence removes it; the main level alone never marks; the mark sits in the padding,
    /// clear of the label, at the narrowest width.
    func testRoutedMarkOnTheLevelsTabTitleAndInANarrowInspector() async throws {
        vc.setSelection([Self.intro])
        let tab = try XCTUnwrap(vc.tabBar.buttons.first { $0.tabID == "levels" })
        XCTAssertFalse(tab.isMarked, "no crosspoint above silence")
        type(vc.audioLevels, "-4")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(-4) }
        XCTAssertFalse(tab.isMarked, "the main level alone never shows it")
        vc.audioLevels.select(.cross(input: 0, output: 1))
        type(vc.audioLevels, "-6")
        await assertEventually("marked") { self.vc.tabBar.buttons.first { $0.tabID == "levels" }?.isMarked == true }
        window.setContentSize(NSSize(width: 520, height: 240))
        vc.view.layoutSubtreeIfNeeded()
        let marked = try XCTUnwrap(vc.tabBar.buttons.first { $0.tabID == "levels" })
        XCTAssertGreaterThanOrEqual(InspectorTabButton.padding, InspectorTabButton.markSize, "clear of the label")
        XCTAssertLessThanOrEqual(marked.frame.maxX, vc.tabBar.scroll.documentView?.frame.width ?? 0)
        vc.audioLevels.select(.cross(input: 0, output: 1))
        type(vc.audioLevels, "-inf")
        await assertEventually("unmarked") { self.vc.tabBar.buttons.first { $0.tabID == "levels" }?.isMarked == false }
        vc.audioLevels.select(.cross(input: 0, output: 0))
        type(vc.audioLevels, "0")
        await assertEventually("the default routing marks it too") {
            self.vc.tabBar.buttons.first { $0.tabID == "levels" }?.isMarked == true
        }
        vc.setSelection([Self.fade])
        XCTAssertEqual(
            vc.tabBar.buttons.first { $0.tabID == "fadeLevels" }?.isMarked, false, "a Fade's Levels tab is never marked"
        )
    }

    /// Flow "Assign Gangs on a Fade cue's Levels tab": the gang button sits below the Fade's other buttons;
    /// pressing it, typing one letter in two outputs' boxes and pressing it again gangs them and brings the
    /// levels back; dragging one fader then moves the other by the same amount.
    func testAssignGangsOnAFadeCuesLevelsTab() async throws {
        showCue(Self.fade)
        let p = vc.fadeLevels
        XCTAssertFalse(p.gangsButton.isHiddenOrHasHiddenAncestor, "on the Fade's Levels tab")
        XCTAssertTrue(p.gangsButton.isEnabled)
        XCTAssertEqual(p.gangsButton.title, loc("levels.fadeGangs"))
        for (o, db) in [(0, "-10"), (1, "-4")] {
            p.select(.output(o))
            type(p, db)
            await assertEventually { self.modelKind(Self.fade)?["levels"]?["output_db"]?.arrayValue?.count == o + 1 }
        }
        for o in 0..<2 {
            let before = sent.count
            p.assignGang("a", to: .output(o))
            await assertEventually { self.sent.count == before + 1 }
        }
        await assertEventually("the gang is stored") {
            self.modelKind(Self.fade)?["levels"]?["gangs"] == .array([.array([.double(0), .double(1)])])
        }
        XCTAssertFalse(p.gangMode, "back in its normal view")
        XCTAssertFalse(p.faders[1].isHidden, "the faders are back")
        XCTAssertTrue(p.matrix.columnLabel(0).hasSuffix(" A"), "each output's name shows its gang")
        XCTAssertTrue(p.matrix.columnLabel(1).hasSuffix(" A"))
        p.select(.output(0))
        drag(p, to: [-8, -6])
        await assertEventually("the second output moved by the same amount") {
            self.modelKind(Self.fade)?["levels"]?["output_db"] == .array([.double(-6), .double(0)])
        }
        XCTAssertEqual(p.faders[2].doubleValue, 0, "and its fader with it")
    }

    /// A Fade aimed at a patch, whose levels hold no gangs, has no gang button, and one pressed for a Fade
    /// aimed at a cue lets go when the target becomes a patch; aimed at a cue again, the button is back.
    func testAFadeAimedAtAPatchHasNoGangsToSet() async throws {
        func aim(_ fields: [String: JSONValue], at type: String) async throws {
            guard case .success = await store.send(command: .setProperty(Self.fade, .kindFields(fields))) else {
                return XCTFail(type)
            }
            await assertEventually { self.modelKind(Self.fade)?["target_type"]?.stringValue ?? "cue" == type }
            await assertEventually { self.vc.cue?.raw["kind"]?["target_type"]?.stringValue ?? "cue" == type }
        }
        showCue(Self.fade)
        let p = vc.fadeLevels
        p.gangsButton.performClick(nil)
        XCTAssertTrue(p.gangMode)
        try await aim(["target_type": .string("patch"), "target_patch": .string(Self.patch.raw)], at: "patch")
        XCTAssertTrue(p.gangsButton.isHiddenOrHasHiddenAncestor, "nothing to press")
        XCTAssertFalse(p.gangMode)
        XCTAssertFalse(p.faders[0].isHidden, "the levels are back")
        try await aim(["target_type": .string("cue")], at: "cue")
        XCTAssertFalse(p.gangsButton.isHiddenOrHasHiddenAncestor)
    }

    func testFadeControlsLockedInShowMode() async throws {
        vc.setSelection([Self.fade])
        vc.isLocked = true
        let f = vc.fadeSettings
        for c in [f.durationField, f.curvePopup, f.domainPopup, f.intensityField, f.resetButton, f.stopCheck]
            as [NSControl]
        {
            XCTAssertFalse(c.isEnabled)
        }
        XCTAssertFalse(f.risingView.isEditable)
        f.curvePopup.selectItem(at: 1)
        fire(f.curvePopup)
        type(vc.fadeLevels, "-3")
        await settle()
        XCTAssertTrue(sent.isEmpty)
        XCTAssertFalse(vc.fadeLevels.activeCheck.isEnabled)
    }

    /// Levels tab, faders: they run from the workspace's minimum to its maximum with 0 dB part-way up, and
    /// a level above 0 dB shows at its own place.
    func testLevelsFadersReachTheWorkspaceMaximumWithZeroDbPartWay() async throws {
        vc.setSelection([Self.intro])
        let p = vc.audioLevels
        XCTAssertEqual(p.fader.maxValue, store.volumeLimits.max)
        XCTAssertGreaterThan(p.fader.maxValue, 0, "above 0 dB")
        XCTAssertEqual(p.fader.doubleValue, 0, "0 dB is part-way, not at the top")
        XCTAssertLessThan(p.fader.doubleValue, p.fader.maxValue)
        type(p, "+6")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(6) }
        XCTAssertEqual(p.levelField.stringValue, "6.0")
        XCTAssertEqual(p.fader.doubleValue, 6, "at its own place")
        XCTAssertEqual(p.levels?.master, 6, "showing the fader did not change the level")
        drag(p, to: [store.volumeLimits.max])
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["master_db"] == .double(self.store.volumeLimits.max)
        }
    }

    /// Levels tab: a button clears every mute, a button opens the cue's patch editor, an off crosspoint is
    /// drawn blank, and there is no block for a separately selected level.
    func testLevelsTabClearsMutesOpensThePatchEditorDrawsOffCrosspointsBlankAndHasNoSelectedLevelBlock()
        async throws
    {
        showCue(Self.intro)
        window.layoutIfNeeded()
        let p = vc.audioLevels
        // No block for the chosen level: no name of it, no mute box, no gang box in the tab.
        var texts: [String] = []
        var boxes: [String] = []
        func walk(_ v: NSView) {
            if let t = v as? NSTextField, !t.isHidden { texts.append(t.stringValue) }
            if let b = v as? NSButton, !b.isHidden { boxes.append(b.title) }
            v.subviews.forEach(walk)
        }
        walk(p.view)
        XCTAssertFalse(texts.contains(loc("levels.master")), "no name of the chosen level: \(texts)")
        XCTAssertFalse(boxes.contains(loc("levels.mute")), "no mute box: \(boxes)")
        XCTAssertEqual(
            boxes.filter { !$0.isEmpty }.sorted(),
            [
                loc("levels.clearMutes"), loc("levels.editPatch"), loc("levels.gangs"), loc("levels.setDefault"),
                loc("levels.setSilent"),
            ]
            .sorted(), "the column is buttons only")
        // Clear Mutes: off with nothing muted; on after two mutes; one click un-mutes both.
        XCTAssertFalse(p.clearMutesButton.isEnabled)
        XCTAssertTrue(p.muteFromMenu(.output(0)))
        XCTAssertTrue(p.muteFromMenu(.output(1)))
        await assertEventually("both muted") {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?.allSatisfy { $0["mute"] == .bool(true) }
                == true
        }
        XCTAssertTrue(p.clearMutesButton.isEnabled)
        p.clearMutesButton.performClick(nil)
        await assertEventually("no mute is left") {
            self.modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?.allSatisfy { $0["mute"] == .bool(false) }
                == true
        }
        XCTAssertEqual(
            modelKind(Self.intro)?["levels"]?["outputs"]?.arrayValue?.map { $0["db"] }, [.double(0), .double(0)],
            "the levels are kept")
        await assertEventually { !p.clearMutesButton.isEnabled }
        // Edit Patch opens the cue's patch.
        XCTAssertTrue(p.editPatchButton.isEnabled)
        var opened: [ModelID] = []
        vc.onEditPatch = { opened.append($0) }
        p.editPatchButton.performClick(nil)
        XCTAssertEqual(opened.count, 1, "the patch editor is asked for the cue's patch")
        // An off crosspoint is an empty box; a routed one shows its level.
        p.select(.cross(input: 0, output: 0))
        type(p, "-6")
        await assertEventually("the route is made") {
            self.modelKind(Self.intro)?["levels"]?["crosspoints"]?.arrayValue?.contains { $0["db"] == .double(-6) }
                == true
        }
        await assertEventually { p.levels?.db(.cross(input: 0, output: 0)) == -6 }
        let off = p.matrix.rect(of: .cross(input: 0, output: 1))
        let on = p.matrix.rect(of: .cross(input: 0, output: 0))
        let rep = try drawn(p.matrix)
        XCTAssertEqual(inkedPixels(rep, off.insetBy(dx: 4, dy: 4)), 0, "an off crosspoint is blank")
        XCTAssertGreaterThan(inkedPixels(rep, on.insetBy(dx: 4, dy: 4)), 0, "a routed one shows its level")
    }

    /// In a light window an off crosspoint is a light empty box and a fader knob has body against its
    /// track; with no channel sent, the meter draws no bar at all.
    func testLevelsTabReadsInALightWindowAndDrawsNoEmptyMeterBar() async throws {
        showCue(Self.intro)
        window.layoutIfNeeded()
        let p = vc.audioLevels
        func sum(_ c: NSColor) -> CGFloat { c.redComponent + c.greenComponent + c.blueComponent }
        let off = p.matrix.rect(of: .cross(input: 0, output: 1)).insetBy(dx: 4, dy: 4)
        func boxFill(_ name: NSAppearance.Name) throws -> CGFloat {
            p.matrix.appearance = NSAppearance(named: name)
            var rep: NSBitmapImageRep?
            p.matrix.effectiveAppearance.performAsCurrentDrawingAppearance { rep = try? self.drawn(p.matrix) }
            let r = try XCTUnwrap(rep)
            let c = try XCTUnwrap(
                r.colorAt(x: Int(off.minX), y: r.pixelsHigh - 1 - Int(off.minY))?.usingColorSpace(.sRGB))
            return sum(c)
        }
        // The window's own background shows through the translucent box: compare against the dark box.
        XCTAssertGreaterThan(try boxFill(.aqua), try boxFill(.darkAqua) + 0.9, "light box is light, dark box dark")
        XCTAssertGreaterThan(try boxFill(.aqua), 1.5, "a light well in a light window")
        // The knob: not near-white on a light window.
        let fader = try XCTUnwrap(p.faders.first)
        fader.appearance = NSAppearance(named: .aqua)
        let rep = try renderView(fader, background: .white)
        let knob = fader.cell.map { ($0 as? NSSliderCell)?.knobRect(flipped: fader.isFlipped) } ?? nil
        let k = try XCTUnwrap(knob)
        let c = try XCTUnwrap(
            rep.colorAt(x: Int(k.midX * 2), y: Int((fader.bounds.height - k.midY) * 2))?.usingColorSpace(.sRGB))
        XCTAssertLessThan(sum(c), 2.4, "the knob has body against a white window: \(c)")
        // No channels sent: nothing drawn.
        let meter = MeterView()
        meter.frame = NSRect(x: 0, y: 0, width: 100, height: 22)
        let mrep = try renderView(meter)
        XCTAssertEqual(mrep.colorAt(x: 10, y: 10)?.alphaComponent ?? 1, 0, accuracy: 0.001, "no empty bar")
    }

    private func drawn(_ m: LevelMatrixView) throws -> NSBitmapImageRep {
        let rep = try XCTUnwrap(
            NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: Int(m.bounds.width), pixelsHigh: Int(m.bounds.height),
                bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                bytesPerRow: 0, bitsPerPixel: 0))
        let context = try XCTUnwrap(NSGraphicsContext(bitmapImageRep: rep))
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        m.draw(m.bounds)
        NSGraphicsContext.restoreGraphicsState()
        return rep
    }

    /// Pixels in `rect` (view coordinates) that differ from the box's own fill: the digits.
    private func inkedPixels(_ rep: NSBitmapImageRep, _ rect: NSRect) -> Int {
        func sum(_ c: NSColor) -> CGFloat { c.redComponent + c.greenComponent + c.blueComponent }
        guard let fill = rep.colorAt(x: Int(rect.minX), y: rep.pixelsHigh - 1 - Int(rect.minY))?.usingColorSpace(.sRGB)
        else { return 0 }
        var n = 0
        // The bitmap is not flipped and the view is: pixel rows run from the view's bottom.
        for vy in Int(rect.minY)..<Int(rect.maxY) {
            let y = rep.pixelsHigh - 1 - vy
            for x in Int(rect.minX)..<Int(rect.maxX) {
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), abs(sum(c) - sum(fill)) > 0.3 { n += 1 }
            }
        }
        return n
    }

    // MARK: A full 64-output patch

    func testSixtyFourOutputMatrixStaysResponsive() throws {
        var kind = TestSnapshots.audioKind("big.wav")
        let output = JSONValue.object(["db": .double(-6), "mute": .bool(false)])
        let points = (0..<64).flatMap { i in
            (0..<64).map { o in
                JSONValue.object([
                    "input": .int(Int64(i)), "output": .int(Int64(o)), "db": .double(-3), "mute": .bool(false),
                ])
            }
        }
        kind["levels"] = .object([
            "master_db": .double(0), "outputs": .array(Array(repeating: output, count: 64)),
            "crosspoints": .array(points), "gangs": .array([]),
        ])
        let set = try XCTUnwrap(LevelSet(kind: kind))
        XCTAssertEqual(set.crosspoints.count, 4096)
        let panel = LevelsPanel(isFade: false)
        panel.view.frame = NSRect(x: 0, y: 0, width: 800, height: 300)
        panel.show(set, inputs: 64, outputs: 64)
        panel.view.layoutSubtreeIfNeeded()
        let m = panel.matrix
        // A whole redraw: the cells are drawn text, not 4,096 views.
        _ = try renderView(m)
        _ = set.json(into: kind)
        XCTAssertEqual(m.subviews.count, 0, "no per-cell views")
        XCTAssertEqual(m.outputCount, 64)
        XCTAssertEqual(m.inputs, 64)
        XCTAssertEqual(m.slot(at: NSPoint(x: m.bounds.maxX - 1, y: m.bounds.maxY - 1)), .cross(input: 63, output: 63))
    }

    // MARK: Trim tab (#953) and input levels (#803)

    /// Selects the cue and brings its Trim tab on screen.
    private func showTrim(_ id: ModelID) {
        vc.setSelection([id])
        vc.tabView.selectTabViewItem(withIdentifier: "trim")
        vc.view.layoutSubtreeIfNeeded()
    }

    private func trims(_ id: ModelID) -> (main: JSONValue?, outputs: JSONValue?) {
        let levels = modelKind(id)?["levels"]
        return (levels?["trim_db"], levels?["output_trim_db"])
    }

    /// Flow: an Audio cue selected → the inspector has a Trim tab after Levels, in QLab's order; it
    /// shows a main slider and field at 0 dB and one per output of the cue's patch, and a note that
    /// Fade cues cannot change the trim.
    func testAnAudioCueHasATrimTabAfterLevelsWithAMainAndAPerOutputTrimAt0AndANoteThatFadesCannotChangeIt()
        async throws
    {
        showTrim(Self.intro)
        XCTAssertEqual(tabs().suffix(3), ["levels", "trim", "audioFx"], "after Levels")
        XCTAssertEqual(vc.tabView.selectedTabViewItem?.label, loc("inspector.tab.trim"))
        let p = vc.trimLevels
        XCTAssertEqual(p.matrix.outputCount, 2, "one per cue output of the patch")
        XCTAssertEqual(p.faders.count, 3, "the main trim's and one per output")
        XCTAssertEqual(p.matrix.inputs, 0, "no crosspoints")
        for slot in [LevelSet.Slot.master, .output(0), .output(1)] {
            XCTAssertEqual(p.levels?.db(slot), 0, "\(slot) at 0 dB")
        }
        XCTAssertEqual(p.levelField.stringValue, "0.0")
        XCTAssertEqual(p.faders.map(\.doubleValue), [0, 0, 0])
        XCTAssertFalse(p.trimNote.isHidden)
        XCTAssertEqual(p.trimNote.stringValue, loc("trim.note"))
        XCTAssertTrue(p.editPatchButton.isEnabled)
        try assertInsideTheTab(p)
        let rep = try drawn(p.matrix)
        XCTAssertGreaterThan(
            inkedPixels(rep, p.matrix.rect(of: .output(1)).insetBy(dx: 4, dy: 4)), 0, "the field shows its value")
    }

    /// Flow: an idle cue at 0 dB → the main trim dragged to -6 → the field shows -6, the Levels tab
    /// is unchanged, and undo restores 0.
    func testDraggingAnIdleCuesMainTrimToMinus6ShowsMinus6LeavesItsLevelsAndUndoRestores0() async throws {
        showTrim(Self.intro)
        let before = try XCTUnwrap(modelKind(Self.intro)?["levels"])
        let p = vc.trimLevels
        p.select(.master)
        drag(p, to: [-2, -4.3, -6])
        await assertEventually("the engine has the trim") { self.trims(Self.intro).main == .double(-6) }
        XCTAssertEqual(sent.count, 3, "each move of the drag is sent")
        XCTAssertEqual(Set(sent.map(\.coalesce)).count, 1, "with one key: one undo step")
        XCTAssertEqual(p.levelField.stringValue, "-6.0")
        var levels = try XCTUnwrap(modelKind(Self.intro)?["levels"]?.objectValue)
        levels["trim_db"] = nil
        XCTAssertEqual(JSONValue.object(levels), before, "the cue's levels are as they were")
        vc.tabView.selectTabViewItem(withIdentifier: "levels")
        XCTAssertEqual(vc.audioLevels.levels?.db(.master), 0, "the Levels tab's main level is unchanged")
        guard case .success = await store.undo() else { return XCTFail("undo") }
        await assertEventually("one undo restores 0") { self.modelKind(Self.intro)?["levels"] == before }
        XCTAssertEqual(p.levels?.db(.master), 0)
        XCTAssertEqual(p.faders[0].doubleValue, 0)
    }

    /// A playing cue's Trim tab with an output's box selected → its main fader pressed and moved, as a mouse
    /// drag drives it (gesture begun by the press, the slider's action per move, ended on release) → the
    /// main trim follows the fader, its box shows it and it is selected; the levels are not touched.
    func testPressingAndMovingAPlayingCuesMainTrimFaderSetsTheMainTrim() async throws {
        showTrim(Self.intro)
        let p = vc.trimLevels
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        p.select(.output(0))
        let main = p.faders[0]
        XCTAssertEqual(main.maxValue, 12, "up to +12 dB")
        main.onGestureBegin?()
        for v in [3.0, 5.5, 7.25] {
            main.doubleValue = v
            fire(main)
        }
        main.onGestureEnd?()
        await assertEventually("the engine has the main trim") { self.trims(Self.intro).main == .double(7.3) }
        XCTAssertEqual(p.selection, .master, "the pressed fader's box is selected")
        XCTAssertEqual(p.levelField.stringValue, "7.3")
        XCTAssertEqual(main.doubleValue, 7.3, accuracy: 0.001)
        XCTAssertNil(trims(Self.intro).outputs, "no output trim moved")
    }

    /// Flow: a playing cue, main trim at 0 → -12 typed into an output's trim → that output's meter
    /// drops by 12 dB within the next update and the other output's is unchanged.
    func testMinus12TypedIntoAPlayingCuesOutputTrimDropsThatOutputsMeterBy12AndLeavesTheOther() async throws {
        try await reopenWithLevels(ofCue: 0, tone: 6) {
            $0.set("crosspoints", .array([Self.cross(0, 0, 0), Self.cross(0, 1, 0)]))
        }
        showTrim(Self.intro)
        let p = vc.trimLevels
        showMeters(p)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let first = try await heard(Self.intro, channel: 0)
        let second = try await heard(Self.intro, channel: 1)
        XCTAssertGreaterThan(second.meter, 0.01, "output 2's meter shows the tone")
        typeInBox(p, .output(1), "-12")
        await assertEventually("the engine has the trim") {
            self.trims(Self.intro).outputs == .array([.double(0), .double(-12)])
        }
        XCTAssertNil(trims(Self.intro).main, "the main trim stays at 0")
        let trimmed = try await heard(Self.intro, channel: 1)
        XCTAssertEqual(Double(trimmed.meter / second.meter), 0.251, accuracy: 0.02, "output 2: 12 dB down")
        let other = try await heard(Self.intro, channel: 0)
        XCTAssertEqual(Double(other.meter / first.meter), 1, accuracy: 0.03, "output 1 unchanged")
    }

    /// Flow: the cue's patch changes to one with fewer outputs → the Trim tab lists the new outputs,
    /// and the trim of an output that no longer exists is kept in the file and returns with it.
    func testAPatchWithFewerOutputsListsItsOutputsOnTheTrimTabAndKeepsTheOtherTrimsUntilTheyReturn() async throws {
        try await reopenWithLevels(ofCue: 0, patchOutputs: 3) {
            $0.set("output_trim_db", .array([.double(-1), .double(-3), .double(-9)]))
        }
        showTrim(Self.intro)
        let p = vc.trimLevels
        XCTAssertEqual(p.matrix.outputCount, 3)
        guard case .success = await store.send(command: .setPatchOutputCount(Self.patch, 1)) else {
            return XCTFail("fewer outputs")
        }
        await assertEventually("the tab lists the patch's one output") { p.matrix.outputCount == 1 }
        XCTAssertEqual(p.faders.count, 2)
        p.select(.output(0))
        type(p, "-2")
        await assertEventually("the trims of the outputs gone are kept") {
            self.trims(Self.intro).outputs == .array([.double(-2), .double(-3), .double(-9)])
        }
        guard case .success = await store.send(command: .setPatchOutputCount(Self.patch, 3)) else {
            return XCTFail("outputs back")
        }
        await assertEventually("they return with the outputs") { p.matrix.outputCount == 3 }
        XCTAssertEqual(p.levels?.db(.output(1)), -3)
        XCTAssertEqual(p.levels?.db(.output(2)), -9)
    }

    /// Flow: +50 typed as a trim → refused with the allowed range in words, the old value kept; a
    /// hand-edited show file with a trim out of range loads with it clamped, never a crash.
    func testATrimTypedAbovePlus12IsRefusedWithTheRangeInWordsAndAnOutOfRangeFileLoadsClamped() async throws {
        try await reopenWithLevels(ofCue: 0) {
            $0.set("trim_db", .double(50))
            $0.set("output_trim_db", .array([.double(-200), .double(13)]))
        }
        showTrim(Self.intro)
        let p = vc.trimLevels
        XCTAssertEqual(p.levels?.db(.master), 12, "loaded clamped to the maximum")
        XCTAssertEqual(p.levels?.db(.output(0)), LevelText.silence, "below silence is silent")
        XCTAssertEqual(p.levels?.db(.output(1)), 12)
        typeInBox(p, .output(0), "-4")
        await assertEventually { self.trims(Self.intro).outputs?.arrayValue?.first == .double(-4) }
        let count = sent.count
        typeInBox(p, .output(0), "+50")
        await settle()
        XCTAssertEqual(sent.count, count, "nothing is sent")
        XCTAssertEqual(vc.messageLabel.stringValue, String(format: loc("trim.range"), "12.0"))
        XCTAssertEqual(p.levelField.stringValue, "-4.0", "the old value stays")
        XCTAssertEqual(trims(Self.intro).outputs?.arrayValue?.first, .double(-4))
        XCTAssertTrue(p.levelField.isHidden, "the box closes")
    }

    /// Flow: Show Mode → the trim cannot be changed (the inspector is locked) and a cue whose trim was
    /// set earlier plays with it.
    func testInShowModeTheTrimIsLockedAndACueWhoseTrimWasSetEarlierPlaysWithIt() async throws {
        try await reopenWithLevels(ofCue: 0, tone: 6) { $0.set("crosspoints", .array([Self.cross(0, 0, 0)])) }
        showTrim(Self.intro)
        let p = vc.trimLevels
        showMeters(p)
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start") }
        let untrimmed = try await heard(Self.intro, channel: 0)
        guard case .success = await store.transport(.hardStop(cue: Self.intro)) else { return XCTFail("stop") }
        typeInBox(p, .master, "-6")
        await assertEventually { self.trims(Self.intro).main == .double(-6) }
        let count = sent.count
        vc.isLocked = true
        for c in [p.levelField, p.fader, p.clearMutesButton, p.editPatchButton] as [NSControl] {
            XCTAssertFalse(c.isEnabled)
        }
        XCTAssertFalse(p.muteFromMenu(.output(0)), "no mute in Show Mode")
        type(p, "-20")
        drag(p, to: [-30])
        await settle()
        XCTAssertEqual(sent.count, count, "nothing reaches the engine in Show Mode")
        guard case .success = await store.transport(.start(cue: Self.intro)) else { return XCTFail("start again") }
        let trimmed = try await heard(Self.intro, channel: 0)
        XCTAssertEqual(Double(trimmed.meter / untrimmed.meter), 0.501, accuracy: 0.03, "played 6 dB down")
        vc.isLocked = false
        XCTAssertTrue(p.levelField.isEnabled)
    }

    /// Flow: a narrow window → the trim sliders and fields are laid out in the width left, none
    /// clipped, and a cue with many outputs scrolls.
    func testANarrowWindowLaysTheTrimsOutInTheWidthLeftAndACueWithManyOutputsScrolls() async throws {
        try await reopenWithLevels(ofCue: 0, patchOutputs: 64) { _ in }
        window.setContentSize(NSSize(width: 420, height: 260))
        showTrim(Self.intro)
        let p = vc.trimLevels
        vc.view.layoutSubtreeIfNeeded()
        try assertInsideTheTab(p)
        let tab = try XCTUnwrap(p.scroll.superview)
        XCTAssertTrue(tab.bounds.contains(p.sideScroll.frame), "the note and buttons lie inside the tab")
        XCTAssertEqual(p.matrix.outputCount, 64)
        XCTAssertGreaterThan(p.board.frame.width, p.scroll.contentView.bounds.width, "the outputs scroll")
        let m = p.matrix
        XCTAssertEqual(shown(p, m.rect(of: .master), of: m).size, m.rect(of: .master).size, "the main box shows")
        p.select(.output(63))
        m.scrollToVisible(m.rect(of: .output(63)))
        XCTAssertEqual(
            shown(p, m.rect(of: .output(63)), of: m).width, m.rect(of: .output(63)).width, "scrolled to the last")
        typeInBox(p, .output(63), "-3")
        await assertEventually { self.trims(Self.intro).outputs?.arrayValue?.count == 64 }
        XCTAssertEqual(trims(Self.intro).outputs?.arrayValue?.last, .double(-3))
        try assertInsideTheTab(p)
        _ = try renderView(vc.view)
    }

    /// Flow (#803): an Audio cue on a two-channel file, Levels tab → each input row starts with its
    /// input level's field (the inputs column, before the crosspoints), at 0 dB on a new cue; it is
    /// typed in and dragged as the other levels are.
    func testATwoChannelCuesLevelsTabHasAnInputLevelPerRowAt0BeforeTheCrosspoints() async throws {
        showCue(Self.intro)
        let p = vc.audioLevels
        let m = p.matrix
        XCTAssertEqual(m.inputs, 2)
        XCTAssertTrue(m.showsInputs)
        for i in 0..<2 {
            XCTAssertEqual(p.levels?.db(.input(i)), 0, "input \(i + 1) at 0 dB")
            let box = m.rect(of: .input(i))
            let first = m.rect(of: .cross(input: i, output: 0))
            XCTAssertLessThanOrEqual(box.maxX, first.minX, "left of the crosspoints")
            XCTAssertEqual(box.midY, first.midY, "on its row")
            XCTAssertEqual(m.slot(at: NSPoint(x: box.midX, y: box.midY)), .input(i))
        }
        let rep = try drawn(m)
        XCTAssertGreaterThan(inkedPixels(rep, m.rect(of: .input(1)).insetBy(dx: 4, dy: 4)), 0, "the field shows 0")
        typeInBox(p, .input(1), "-9")
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["input_db"] == .array([.double(0), .double(-9)])
        }
        XCTAssertEqual(p.levels?.db(.input(1)), -9)
        XCTAssertNil(sent.last?.command["property"]?["value"]?["media"], "only the levels are sent")
        // A drag on the box moves it; never above 0 dB.
        m.onPress?(true)
        m.onDrag?(.input(0), -4, true)
        m.onDrag?(.input(0), -5, false)
        m.onDragEnd?()
        m.onPress?(false)
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["input_db"] == .array([.double(-5), .double(-9)])
        }
        // Arrows walk from a crosspoint to its row's input level.
        p.select(.cross(input: 1, output: 0))
        window.makeFirstResponder(m)
        let left = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\u{F702}", charactersIgnoringModifiers: "\u{F702}", isARepeat: false,
                keyCode: 123))
        m.keyDown(with: left)
        XCTAssertEqual(p.selection, .input(1))
        _ = await store.undo()
        _ = await store.undo()
        await assertEventually("undo restores none") { self.modelKind(Self.intro)?["levels"]?["input_db"] == nil }
    }

    /// Flow (#803): a narrow window and a cue with many channels → the input fields are laid out in
    /// the width left, none clipped, and the grid scrolls as before.
    func testANarrowWindowWithManyChannelsKeepsTheInputFieldsInViewAndTheGridScrolls() async throws {
        try await reopenWithLevels(ofCue: 0, patchOutputs: 16, tone: 1, channels: 16) { levels in
            levels.set("crosspoints", .array((0..<16).map { Self.cross($0, $0, 0) }))
        }
        window.setContentSize(NSSize(width: 420, height: 260))
        showCue(Self.intro)
        let p = vc.audioLevels
        let m = p.matrix
        vc.view.layoutSubtreeIfNeeded()
        try assertInsideTheTab(p)
        await assertEventually("the file's 16 channels are rows") { m.inputs == 16 }

        XCTAssertGreaterThan(p.board.frame.height, p.scroll.contentView.bounds.height, "the rows scroll")
        XCTAssertEqual(shown(p, m.rect(of: .input(0)), of: m).size, m.rect(of: .input(0)).size, "input 1 shows whole")
        p.select(.input(15))
        m.scrollToVisible(m.rect(of: .input(15)))
        XCTAssertEqual(
            shown(p, m.rect(of: .input(15)), of: m).size, m.rect(of: .input(15)).size, "scrolled to input 16")
        typeInBox(p, .input(15), "-6")
        await assertEventually { self.modelKind(Self.intro)?["levels"]?["input_db"]?.arrayValue?.count == 16 }
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["input_db"]?.arrayValue?.last, .double(-6))
        try assertInsideTheTab(p)
        _ = try renderView(vc.view)
    }

    // MARK: A Fade's input levels (#958)

    /// A click (or `count` clicks) on the box of `slot`, as the mouse gives it to the matrix.
    private func click(_ m: LevelMatrixView, _ slot: LevelSet.Slot, count: Int = 1) throws {
        let r = m.rect(of: slot)
        let at = m.convert(NSPoint(x: r.midX, y: r.midY), to: nil)
        for n in 1...count {
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                let e = try XCTUnwrap(
                    NSEvent.mouseEvent(
                        with: type, location: at, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                        context: nil, eventNumber: 0, clickCount: n, pressure: 1))
                if type == .leftMouseDown { m.mouseDown(with: e) } else { m.mouseUp(with: e) }
            }
        }
    }

    /// A drag on the box of `slot` by `points` (up is louder).
    private func dragBox(_ m: LevelMatrixView, _ slot: LevelSet.Slot, up points: CGFloat) throws {
        let r = m.rect(of: slot)
        let start = NSPoint(x: r.midX, y: r.midY)
        let end = NSPoint(x: r.midX, y: r.midY + (m.isFlipped ? -points : points))
        for (type, p) in [
            (NSEvent.EventType.leftMouseDown, start), (.leftMouseDragged, end), (.leftMouseUp, end),
        ] {
            let e = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: m.convert(p, to: nil), modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
            switch type {
            case .leftMouseDown: m.mouseDown(with: e)
            case .leftMouseDragged: m.mouseDragged(with: e)
            default: m.mouseUp(with: e)
            }
        }
    }

    private func fadeInputs() -> JSONValue? { modelKind(Self.fade)?["levels"]?["input_db"] }

    /// Whether the box of `slot` shows a number (an active Fade level does, an inactive one is empty).
    private func showsNumber(_ m: LevelMatrixView, _ slot: LevelSet.Slot) throws -> Bool {
        try inkedPixels(drawn(m), m.rect(of: slot).insetBy(dx: 4, dy: 4)) > 0
    }

    /// The demo show with the Intro cue's tone on cue outputs 100 (input 1, also heard on device
    /// output 1) and 99 (input 2), the Fade aimed at it, half a second long, leaving it playing.
    private func reopenForInputFade(tone: Double = 6, _ edit: @escaping (inout JSONValue) -> Void = { _ in })
        async throws
    {
        try await reopenWithLevels(
            ofCue: 0, patchOutputs: 128, patchCrosspoints: [Self.output100ToDevice1], tone: tone
        ) {
            $0.set("outputs", Self.outputs128())
            $0.set("crosspoints", .array([Self.cross(0, 99, 0), Self.cross(1, 98, 0)]))
            edit(&$0)
        }
        await aimFadeAtIntro()
        // The demo Fade fades the main level; these Fades move input levels alone.
        showCue(Self.fade)
        let p = vc.fadeLevels
        p.select(.master)
        p.activeCheck.state = .off
        fire(p.activeCheck)
        await assertEventually { self.modelKind(Self.fade)?["levels"]?["master_db"]?.doubleValue == nil }
    }

    /// Runs the Intro cue, then the Fade: what its inputs 1 and 2 give their outputs after the Fade,
    /// each over what it gave before.
    private func inputsAfterTheFade() async throws -> (input1: Double, input2: Double) {
        showCue(Self.intro)
        showMeters(vc.audioLevels)
        guard case .success = await store.transport(.start(cue: Self.intro)) else {
            XCTFail("GO on the Audio cue was refused")
            return (.nan, .nan)
        }
        let before1 = try await heard(Self.intro, channel: 99).meter
        let before2 = try await heard(Self.intro, channel: 98).meter
        XCTAssertGreaterThan(before1, 0.01, "the tone is heard")
        guard case .success = await store.transport(.start(cue: Self.fade)) else {
            XCTFail("GO on the Fade was refused")
            return (.nan, .nan)
        }
        try await play(0.7)
        let after1 = try await heard(Self.intro, channel: 99).meter
        let after2 = try await heard(Self.intro, channel: 98).meter
        return (Double(after1 / before1), Double(after2 / before2))
    }

    /// Flow "Input boxes for a target": a Fade of the two-channel Intro cue starts each crosspoint row
    /// with its number and an input box, one row per input, all inactive.
    func testInputBoxesForATarget() async throws {
        showCue(Self.fade)
        let p = vc.fadeLevels
        let m = p.matrix
        XCTAssertTrue(m.showsInputs)
        XCTAssertEqual(m.inputs, 2, "one row per input of the target")
        for i in 0..<2 {
            XCTAssertEqual(p.levels?.isActive(.input(i)), false, "input \(i + 1) starts inactive")
            XCTAssertFalse(try showsNumber(m, .input(i)), "an inactive box is empty")
            let box = m.rect(of: .input(i))
            let first = m.rect(of: .cross(input: i, output: 0))
            XCTAssertLessThanOrEqual(box.maxX, first.minX, "left of the crosspoints")
            XCTAssertEqual(box.midY, first.midY, "on its row")
            XCTAssertEqual(m.slot(at: NSPoint(x: box.midX, y: box.midY)), .input(i))
        }
        XCTAssertNil(fadeInputs())
    }

    /// Flow "A typed input level fades": -12 typed in input 1's box draws it active; GO the Intro cue,
    /// then the Fade: input 1 ends 12 dB down, input 2 as it was, and the Intro cue's own Levels tab
    /// still shows its input levels at 0 dB.
    func testATypedInputLevelFades() async throws {
        try await reopenForInputFade()
        showCue(Self.fade)
        let p = vc.fadeLevels
        typeInBox(p, .input(0), "-12")
        await assertEventually { self.fadeInputs() == .array([.double(-12)]) }
        XCTAssertEqual(p.levels?.isActive(.input(0)), true)
        XCTAssertTrue(try showsNumber(p.matrix, .input(0)), "the box shows its level")
        XCTAssertFalse(try showsNumber(p.matrix, .input(1)))
        let (input1, input2) = try await inputsAfterTheFade()
        XCTAssertEqual(input1, pow(10, -12.0 / 20), accuracy: 0.02, "input 1 faded to -12 dB")
        XCTAssertEqual(input2, 1, accuracy: 0.02, "input 2 untouched")
        XCTAssertEqual(store.cueStates[Self.intro]?.state, .running)
        showCue(Self.intro)
        XCTAssertEqual(vc.audioLevels.levels?.db(.input(0)), 0, "the cue's own input level stays")
        XCTAssertNil(modelKind(Self.intro)?["levels"]?["input_db"])
    }

    /// Flow "Deactivate by clicking": a click on the active input 1 box, another box chosen, turns it
    /// off; a click on input 2's turns it on at 0 dB; a double-click types without turning it on or
    /// off (QLab 5 manual p. 200). Run, the Fade leaves input 1 alone.
    func testDeactivateByClicking() async throws {
        try await reopenForInputFade()
        showCue(Self.fade)
        let p = vc.fadeLevels
        let m = p.matrix
        let shipped = LevelMatrixView.clickWait
        LevelMatrixView.clickWait = { 0 }
        addTeardownBlock { @MainActor in LevelMatrixView.clickWait = shipped }
        typeInBox(p, .input(0), "-12")
        await assertEventually { self.fadeInputs() == .array([.double(-12)]) }
        p.select(.output(0))
        let edits = sent.count
        try click(m, .input(0))
        await assertEventually("the click turned it off") { self.fadeInputs() == nil }
        XCTAssertEqual(p.selection, .input(0), "and chose it")
        XCTAssertEqual(p.levels?.isActive(.input(0)), false)
        XCTAssertFalse(try showsNumber(m, .input(0)), "drawn inactive")
        XCTAssertEqual(sent.count, edits + 1, "one edit")
        try click(m, .input(1))
        await assertEventually("the click turned input 2 on") { self.fadeInputs() == .array([.null, .double(0)]) }
        XCTAssertTrue(try showsNumber(m, .input(1)))
        // A double-click types in the box, with no toggle.
        try click(m, .input(0), count: 2)
        XCTAssertFalse(p.levelField.isHidden, "the box opens for typing")
        await settle()
        XCTAssertEqual(sent.count, edits + 2, "the double-click toggled nothing")
        window.makeFirstResponder(nil)
        XCTAssertEqual(fadeInputs(), .array([.null, .double(0)]))
        let (input1, input2) = try await inputsAfterTheFade()
        XCTAssertEqual(input1, 1, accuracy: 0.02, "input 1 left alone")
        XCTAssertEqual(input2, 1, accuracy: 0.02, "input 2 faded to where it was")
    }

    /// Flow "Never above 0 dB": +6 typed in an input box reads 0 dB; a drag up stops at 0 dB.
    func testNeverAbove0dB() async throws {
        showCue(Self.fade)
        let p = vc.fadeLevels
        typeInBox(p, .input(1), "+6")
        await assertEventually { self.fadeInputs() == .array([.null, .double(0)]) }
        XCTAssertEqual(p.levels?.db(.input(1)), 0)
        try dragBox(p.matrix, .input(0), up: 80)
        await assertEventually("a drag up from an input not yet on stays at 0") {
            self.fadeInputs() == .array([.double(0), .double(0)])
        }
        try dragBox(p.matrix, .input(0), up: -40)
        await assertEventually { self.fadeInputs()?.arrayValue?.first == .double(-10) }
        try dragBox(p.matrix, .input(0), up: 200)
        await assertEventually("a drag up stops at 0 dB") { self.fadeInputs()?.arrayValue?.first == .double(0) }
    }

    /// Flow "Set Levels from Target": the target's input 2 at -6 dB → Set Levels from Target makes
    /// both input boxes active at the target's levels, the main and crosspoint levels as before.
    func testSetLevelsFromTarget() async throws {
        showCue(Self.intro)
        typeInBox(vc.audioLevels, .input(1), "-6")
        await assertEventually {
            self.modelKind(Self.intro)?["levels"]?["input_db"] == .array([.double(0), .double(-6)])
        }
        showCue(Self.fade)
        let p = vc.fadeLevels
        fire(p.fromTargetButton)
        await assertEventually { self.fadeInputs() == .array([.double(0), .double(-6)]) }
        XCTAssertEqual(p.levels?.isActive(.input(0)), true)
        XCTAssertEqual(p.levels?.db(.input(1)), -6)
        XCTAssertTrue(try showsNumber(p.matrix, .input(1)))
        let levels = modelKind(Self.fade)?["levels"]
        XCTAssertEqual(levels?["master_db"], .double(0))
        XCTAssertEqual(levels?["output_db"], .array([.double(0), .double(0)]))
    }

    /// Flow "Set All Silent Levels": no level of the Fade stays active, input boxes included.
    func testSetAllSilentLevels() async throws {
        showCue(Self.fade)
        let p = vc.fadeLevels
        typeInBox(p, .input(0), "-12")
        await assertEventually { self.fadeInputs() == .array([.double(-12)]) }
        fire(p.silentButton)
        await assertEventually {
            self.fadeInputs() == nil && self.modelKind(Self.fade)?["levels"]?["master_db"]?.doubleValue == nil
        }
        for slot in [LevelSet.Slot.master, .output(0), .input(0), .input(1), .cross(input: 0, output: 0)] {
            XCTAssertEqual(p.levels?.isActive(slot), false, "\(slot)")
        }
    }

    /// Flow "Relative fade": the Intro cue's input 1 at -3 dB, a relative Fade with input 1 at -6:
    /// running it leaves input 1 at -9 dB, 6 dB down from where it was.
    func testRelativeFade() async throws {
        try await reopenForInputFade { $0.set("input_db", .array([.double(-3)])) }
        guard
            case .success = await store.send(
                command: .setProperty(Self.fade, .kindFields(["mode": .string("relative")])))
        else { return XCTFail("relative") }
        showCue(Self.fade)
        typeInBox(vc.fadeLevels, .input(0), "-6")
        await assertEventually { self.fadeInputs() == .array([.double(-6)]) }
        let (input1, input2) = try await inputsAfterTheFade()
        XCTAssertEqual(input1, pow(10, -6.0 / 20), accuracy: 0.02, "-3 moved by -6 is -9")
        XCTAssertEqual(input2, 1, accuracy: 0.02)
        XCTAssertEqual(modelKind(Self.intro)?["levels"]?["input_db"], .array([.double(-3)]))
    }

    /// Flow "A looping target": the Intro cue loops a 0.2 s tone; the Fade's input fade (0.5 s) crosses
    /// its seams and still ends where it was set, the cue playing on.
    func testALoopingTarget() async throws {
        try await reopenForInputFade(tone: 0.2)
        guard
            case .success = await store.send(
                command: .setProperty(Self.intro, .kindFields(["last_slice_play_count": .int(0)])))
        else { return XCTFail("loop") }
        showCue(Self.fade)
        typeInBox(vc.fadeLevels, .input(0), "-20")
        await assertEventually { self.fadeInputs() == .array([.double(-20)]) }
        let (input1, input2) = try await inputsAfterTheFade()
        XCTAssertEqual(input1, pow(10, -20.0 / 20), accuracy: 0.01)
        XCTAssertEqual(input2, 1, accuracy: 0.02)
        XCTAssertEqual(store.cueStates[Self.intro]?.state, .running, "still looping")
    }

    /// Flow "Undo, save and reopen": undo removes a typed input level and redo puts it back; saved and
    /// reopened, the Fade's input levels and which are active are as they were.
    func testUndoSaveAndReopen() async throws {
        showCue(Self.fade)
        let p = vc.fadeLevels
        typeInBox(p, .input(1), "-9")
        await assertEventually { self.fadeInputs() == .array([.null, .double(-9)]) }
        _ = await store.undo()
        await assertEventually("undo") { self.fadeInputs() == nil }
        XCTAssertEqual(p.levels?.isActive(.input(1)), false)
        _ = await store.redo()
        await assertEventually("redo") { self.fadeInputs() == .array([.null, .double(-9)]) }
        guard case .success = await store.save() else { return XCTFail("save") }
        // The saved show folder, copied, is opened as the show file it is.
        let saved = URL(fileURLWithPath: try XCTUnwrap(store.document?.path))
        let copy = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: copy) }
        try FileManager.default.copyItem(at: saved.deletingLastPathComponent(), to: copy)
        var file = try XCTUnwrap(JSONValue.parse(try String(contentsOf: saved, encoding: .utf8)))
        file["workspace"]?.set("id", .string(UUID().uuidString.lowercased()))
        let path = copy.appendingPathComponent(saved.lastPathComponent)
        try file.text().write(to: path, atomically: true, encoding: .utf8)
        let engine = rig.testEngine
        let doc = try await engine.open(path: path.path)
        let reopened = Rig(engine: engine, workspace: doc)
        let connected = await reopened.connect()
        XCTAssertTrue(connected)
        await assertEventually { reopened.store.model != nil }
        rig.client.stop()
        rig = reopened
        store = reopened.store
        vc = InspectorViewController(store: store)
        window.contentView = vc.view
        showCue(Self.fade)
        XCTAssertEqual(fadeInputs(), .array([.null, .double(-9)]))
        XCTAssertEqual(vc.fadeLevels.levels?.isActive(.input(0)), false)
        XCTAssertEqual(vc.fadeLevels.levels?.db(.input(1)), -9)
    }

    /// Flow "No target": the main fader, outputs 1 and 2 and 64 numbered rows, each an input box and
    /// two crosspoints; the matrix scrolls to row 64, whose box takes a level; Set Levels from Target
    /// is off.
    func testNoTarget() async throws {
        guard case .success = await store.send(command: .setProperty(Self.fade, .target(nil))) else {
            return XCTFail("no target")
        }
        await assertEventually { self.modelKind(Self.fade)?["target"]?.stringValue == nil }
        showCue(Self.fade)
        let p = vc.fadeLevels
        let m = p.matrix
        vc.view.layoutSubtreeIfNeeded()
        XCTAssertTrue(m.showsInputs)
        XCTAssertEqual(m.outputCount, 2)
        XCTAssertEqual(m.inputs, 64)
        XCTAssertFalse(p.fromTargetButton.isEnabled)
        XCTAssertGreaterThan(p.board.frame.height, p.scroll.contentView.bounds.height, "the rows scroll")
        try assertInsideTheTab(p)
        m.scrollToVisible(m.rect(of: .input(63)))
        XCTAssertEqual(shown(p, m.rect(of: .input(63)), of: m).size, m.rect(of: .input(63)).size, "row 64 shows")
        XCTAssertEqual(p.levels?.isActive(.input(63)), false)
        typeInBox(p, .input(63), "-3")
        await assertEventually { self.fadeInputs()?.arrayValue?.count == 64 }
        XCTAssertEqual(fadeInputs()?.arrayValue?.last, .double(-3))
    }

    /// Flow "A Group or patch target": no input boxes, the rows as before.
    func testAGroupOrPatchTarget() async throws {
        guard case .success = await store.send(command: .setProperty(Self.fade, .target(TestSnapshots.group))) else {
            return XCTFail("group")
        }
        await assertEventually { self.modelKind(Self.fade)?["target"] == .string(TestSnapshots.group.raw) }
        showCue(Self.fade)
        XCTAssertFalse(vc.fadeLevels.matrix.showsInputs, "a Group's Fade")
        XCTAssertGreaterThan(vc.fadeLevels.matrix.inputs, 0, "its rows are still there")
        guard
            case .success = await store.send(
                command: .setProperty(
                    Self.fade,
                    .kindFields(["target_type": .string("patch"), "target_patch": .string(Self.patch.raw)])))
        else { return XCTFail("patch") }
        await assertEventually { self.modelKind(Self.fade)?["target_type"] == .string("patch") }
        vc.setSelection([])
        showCue(Self.fade)
        XCTAssertFalse(vc.fadeLevels.matrix.showsInputs, "a patch's Fade")
    }
}

/// #445: the Basics tab at the inspector's real height (240 pt) and at minimum and typical widths.
@MainActor
final class InspectorBasicsLayoutTests: XCTestCase {
    private var rig: Rig!
    private var vc: InspectorViewController!
    private var window: NSWindow!

    override func setUp() async throws {
        rig = try Rig.offline(TestSnapshots.show())
        vc = InspectorViewController(store: rig.store)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = vc.view
    }

    override func tearDown() async throws {
        window?.close()
        (window, vc, rig) = (nil, nil, nil)
    }

    private func laidOut(_ cue: ModelID, width: CGFloat) {
        vc.setSelection([cue])
        window.setContentSize(NSSize(width: width, height: 240))
        vc.view.layoutSubtreeIfNeeded()
        vc.tabView.selectedTabViewItem?.view?.layoutSubtreeIfNeeded()
    }

    private func frame(_ v: NSView) -> NSRect { vc.view.convert(v.bounds, from: v) }

    func testNumberAndTargetKeepUsableWidthWithoutOverlap() {
        for width in [CGFloat(520), 900] {
            laidOut(TestSnapshots.intro, width: width)
            XCTAssertEqual(window.contentView?.frame.width, width, "the Basics view must not force the window wider")
            XCTAssertLessThanOrEqual(vc.view.fittingSize.width, 520, "minimum width")
            XCTAssertFalse(vc.tabView.selectedTabViewItem?.view?.hasAmbiguousLayout ?? true)
            let fields: [(String, NSView)] = [
                ("number", vc.numberField), ("duration", vc.durationField), ("preWait", vc.preWaitField),
                ("postWait", vc.postWaitField), ("name", vc.nameField), ("target", vc.targetField),
                ("choose", vc.chooseButton),
            ]
            for (name, v) in fields {
                let f = frame(v)
                // A file cue's target row also holds clear and reveal beside Choose (reveal greyed
                // with no file, as in the reference), so at the least width the field keeps 80 pt.
                XCTAssertGreaterThanOrEqual(f.width, name == "target" ? 80 : 60, "\(name) at \(width)")
                XCTAssertGreaterThanOrEqual(f.height, 14, "\(name) height at \(width)")
                XCTAssertTrue(vc.view.bounds.insetBy(dx: -1, dy: -1).contains(f), "\(name) clipped at \(width)")
            }
            for (i, a) in fields.enumerated() {
                for b in fields[(i + 1)...] {
                    XCTAssertFalse(frame(a.1).intersects(frame(b.1)), "\(a.0) overlaps \(b.0) at \(width)")
                }
            }
            XCTAssertLessThanOrEqual(frame(vc.targetField).maxX, frame(vc.chooseButton).minX, "\(width)")
            XCTAssertEqual(vc.targetField.lineBreakMode, .byTruncatingMiddle)
        }
    }

    func testTargetTooltipCarriesTheFullPath() {
        laidOut(TestSnapshots.intro, width: 900)
        vc.targetField.stringValue = "/Volumes/Show/Act 1/Sound/intro.wav"
        vc.render()
        XCTAssertEqual(vc.targetField.toolTip, vc.targetField.stringValue)
    }
}

/// Tab order by cue kind, the Devamp Settings tab and the Target's clear button (#393).
@MainActor
final class InspectorTabOrderTests: XCTestCase {
    static let devamp: ModelID = "00000000-0000-0000-0000-000000000040"
    private var rig: Rig!
    private var vc: InspectorViewController!
    private var window: NSWindow!

    override func setUp() async throws {
        rig = try await Rig.open("Demo") { show in
            try editShow(show.appendingPathComponent("Demo.openlab")) { ws in
                var extra = TestSnapshots.cueJSON(
                    id: Self.devamp.raw, number: "9", name: "Out of loop",
                    kind: .object([
                        "type": .string("devamp"), "target": .string(TestSnapshots.intro.raw),
                        "start_next_cue": .bool(false), "stop_target_when_slice_ends": .bool(false),
                        "devamp_mode": .string("current_slice"),
                    ]))
                extra.set("triggers", .object(["hotkey": .null, "osc": .null]))
                extra.set("second_trigger", .string("nothing"))
                extra.set("second_trigger_on_release", .bool(false))
                guard var lists = ws["cue_lists"]?.arrayValue else { return }
                lists[0].set("cues", .array((lists[0]["cues"]?.arrayValue ?? []) + [extra]))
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

    private func tabs() -> [String] { vc.tabView.tabViewItems.compactMap { $0.identifier as? String } }

    private var sent: [JSONValue] { rig.wire.commands.compactMap { JSONValue.parse((try? $0.json.text()) ?? "") } }

    private func kind(_ id: ModelID) -> JSONValue? { normalised(rig.store.model?.cue(id)?.raw["kind"]) }

    /// Every kind's tabs are Basics and Triggers, then its own, in the table's order.
    func testTabsFollowTheTableForEveryKind() {
        for kind in CueKindStyle.kinds.keys.sorted() {
            // A Fade aimed at an Audio cue adds the Audio FX tab its target gives it.
            let expected = InspectorTabs.ids(forKind: kind) + (kind == "fade" ? ["fadeAudioFx"] : [])
            XCTAssertEqual(Array(expected.prefix(2)), ["basics", "triggers"], kind)
            let cue = rig.store.model?.cueLists.flatMap { $0.cues }.first { $0.kindType == kind }
            guard let cue else { continue }
            vc.setSelection([cue.id])
            XCTAssertEqual(tabs(), expected, kind)
        }
        XCTAssertEqual(InspectorTabs.ids(forKind: "fade"), ["basics", "triggers", "curve", "fadeLevels"])
        XCTAssertEqual(InspectorTabs.ids(forKind: "devamp"), ["basics", "triggers", "devamp"])
    }

    /// The same cue turned into another kind keeps the tab the operator is on, and that becomes the new
    /// kind's choice.
    func testChangingKindKeepsTheSelectedCommonTab() {
        vc.setSelection([TestSnapshots.intro])
        vc.tabView.selectTabViewItem(at: 1)
        vc.syncTabs(InspectorTabs.ids(forKind: "fade"), kind: "fade", cue: TestSnapshots.intro)
        XCTAssertEqual(vc.tabView.selectedTabViewItem?.identifier as? String, "triggers")
        XCTAssertEqual(vc.chosenTabs["fade"], "triggers")
    }

    /// Another cue of another type opens on its own type's choice, not the tab the last cue was on.
    func testSelectingACueOfAnotherTypeOpensOnItsOwnTab() {
        vc.setSelection([TestSnapshots.intro])
        vc.tabView.selectTabViewItem(at: 1)
        vc.setSelection([TestSnapshots.fade])
        XCTAssertEqual(vc.tabView.selectedTabViewItem?.identifier as? String, "basics")
    }

    func testDevampSettingsEditTheKind() async {
        vc.setSelection([Self.devamp])
        XCTAssertEqual(vc.devampStartNextCheck.state, .off)
        vc.devampStartNextCheck.performClick(nil)
        await assertEventually { self.sent.count == 1 }
        vc.devampModePopup.selectItem(at: 1)
        vc.devampChanged(vc.devampModePopup)
        await assertEventually { self.sent.count == 2 }
        XCTAssertEqual(sent.last?["property"]?["type"], .string("kind_fields"))
        XCTAssertEqual(normalised(sent.first?["property"]?["value"]), .object(["start_next_cue": .bool(true)]))
        let kind = normalised(sent.last?["property"]?["value"])
        XCTAssertEqual(kind, .object(["devamp_mode": .string("looping_cue")]), "only the changed field is sent")
        await assertEventually("the engine stored it") {
            self.kind(Self.devamp)?["devamp_mode"] == .string("looping_cue")
        }
        XCTAssertEqual(self.kind(Self.devamp)?["start_next_cue"], .bool(true))
        XCTAssertEqual(self.kind(Self.devamp)?["target"], .string(TestSnapshots.intro.raw))
    }

    func testShowModeLocksTheDevampTabAndClearButton() async {
        vc.setSelection([Self.devamp])
        vc.isLocked = true
        for c in [vc.devampStartNextCheck, vc.devampStopCheck, vc.devampModePopup, vc.clearTargetButton] as [NSControl]
        {
            XCTAssertFalse(c.isEnabled)
        }
        vc.devampStartNextCheck.state = .on
        vc.devampChanged(vc.devampStartNextCheck)
        vc.clearTargetClicked()
        await settle()
        XCTAssertTrue(sent.isEmpty, "locked edits send nothing")
    }

    func testClearTargetOnAControlCueSendsNoTarget() async {
        vc.setSelection([Self.devamp])
        XCTAssertTrue(vc.clearTargetButton.isEnabled)
        vc.clearTargetClicked()
        await assertEventually { !self.sent.isEmpty }
        XCTAssertEqual(sent.last?["property"]?["type"], .string("target"))
        XCTAssertEqual(sent.last?["property"]?["value"], .null)
        await assertEventually { self.vc.clearTargetButton.isEnabled == false }
    }

    func testClearTargetOnAnAudioCueDropsTheFile() async {
        vc.setSelection([TestSnapshots.intro])
        XCTAssertTrue(vc.clearTargetButton.isEnabled)
        vc.clearTargetClicked()
        await assertEventually { !self.sent.isEmpty }
        XCTAssertEqual(sent.last?["property"]?["type"], .string("media"))
        XCTAssertEqual(sent.last?["property"]?["value"], .null)
        await assertEventually("the engine dropped the file") { self.kind(TestSnapshots.intro)?["media"] == .null }
    }

    /// Labels sit left of the fields, in one column, and still fit 520 x 240 and 900 wide.
    func testBasicsLabelsSitLeftOfTheirFieldsInOneColumn() {
        for width in [CGFloat(520), 900] {
            vc.setSelection([TestSnapshots.intro])
            window.setContentSize(NSSize(width: width, height: 240))
            vc.view.layoutSubtreeIfNeeded()
            vc.tabView.selectedTabViewItem?.view?.layoutSubtreeIfNeeded()
            func frame(_ v: NSView) -> NSRect { vc.view.convert(v.bounds, from: v) }
            let column = [vc.numberField, vc.durationField, vc.preWaitField, vc.postWaitField, vc.continuePopup]
            for (a, b) in zip(column, column.dropFirst()) {
                XCTAssertLessThan(frame(a).midY - frame(b).midY, 40, "one column, top to bottom at \(width)")
                XCTAssertGreaterThan(frame(a).midY, frame(b).midY, "\(width)")
                XCTAssertEqual(frame(a).minX, frame(b).minX, accuracy: 0.5, "fields line up at \(width)")
            }
            for f in column {
                XCTAssertTrue(vc.view.bounds.insetBy(dx: -1, dy: -1).contains(frame(f)), "clipped at \(width)")
                let label = f.superview?.subviews.first as? NSTextField
                XCTAssertNotNil(label)
                if let label {
                    XCTAssertLessThanOrEqual(frame(label).maxX, frame(f).minX, "label left of field at \(width)")
                    XCTAssertEqual(frame(label).midY, frame(f).midY, accuracy: 8, "same row at \(width)")
                }
            }
            XCTAssertTrue(
                vc.view.bounds.insetBy(dx: -1, dy: -1).contains(frame(vc.clearTargetButton)),
                "clear clipped at \(width)")
        }
    }
}

/// Audio effects (AUD-16) in the workspace window on the real engine: the effects tab, the effect windows, a
/// Fade's tab. Each control is used as the mouse and keys use it; what is asserted is what the tab, the window
/// and the list then show and what the engine holds.
@MainActor
final class AudioEffectsTests: XCTestCase {
    /// The cues of `mac/TestShows/Effects`.
    private static func id(_ n: Int) -> ModelID { ModelID(String(format: "00000000-0000-0000-0000-0000000ec%03d", n)) }
    private static let plain = id(1)
    private static let full = id(2)
    private static let fade = id(3)
    private static let fadeOfPlain = id(4)
    private static let mic = id(5)
    private static let fadeOfGone = id(6)
    private static let short = id(7)
    private static let next = id(8)

    private var rig: Rig!
    private var wc: WorkspaceWindowController!
    private var app: AppController?
    private var key: NSWindow?
    private var store: WorkspaceStore { rig.store }
    private var vc: InspectorViewController { wc.inspector }

    override func setUp() async throws {
        rig = try await Rig.open("Effects") { folder in
            try writeTestMedia(folder.appendingPathComponent("media/a.wav"), seconds: 30)
            try writeTestMedia(folder.appendingPathComponent("media/short.wav"), seconds: 2)
        }
        wc = WorkspaceWindowController(store: rig.store)
        wc.presentSheet = { _ in }
        vc.effectWindows.presents = false
        wc.window?.setContentSize(NSSize(width: 1200, height: 800))
        await assertEventually("the show is up") { self.wc.cueList.listID != nil }
    }

    private func close() {
        app?.closeAllWindows()
        wc?.window?.close()
        rig?.client.stop()
        (app, key, wc, rig) = (nil, nil, nil, nil)
    }

    override func tearDown() async throws { close() }

    // MARK: Using the app

    private func show(_ cue: ModelID, tab: String = "audioFx") async {
        wc.cueList.selectAsUser([cue])
        await assertEventually("the inspector shows it") { self.vc.cue?.id == cue && self.tabs.contains(tab) }
        vc.tabView.selectTabViewItem(withIdentifier: tab)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
    }

    private var tabs: [String] { vc.tabView.tabViewItems.compactMap { $0.identifier as? String } }
    private var rows: [EffectRowView] { vc.cueEffects.list.rowViews }
    private var names: [String] { rows.map(\.name.stringValue) }
    private var fadeRows: [EffectRowView] { vc.fadeRate.list.rowViews }
    private func effects(_ cue: ModelID) -> [CueEffect] { CueEffect.list(of: store.model?.cue(cue)) }
    private var undoable: Int {
        rig.wire.sent.filter { if case .command = $0 { return true } else { return false } }.count
    }

    private func add(_ kind: String) throws {
        let popup = vc.cueEffects.addPopup
        let index = popup.indexOfItem(withTitle: loc("effect.kind.\(kind)"))
        XCTAssertGreaterThan(index, 0, "\(kind) is offered")
        popup.selectItem(at: index)
        _ = popup.target?.perform(popup.action, with: popup)
    }

    /// The open window of the effect in row `n` (from 0) of `cue`.
    private func window(_ cue: ModelID, _ n: Int) throws -> EffectWindowController {
        let made = try XCTUnwrap(vc.effectWindows.window(of: cue, effects(cue)[n].id))
        made.window?.contentView?.layoutSubtreeIfNeeded()
        return made
    }

    private func texts(in view: NSView) -> [NSTextField] {
        view.subviews.flatMap { ($0 as? NSTextField).map { [$0] } ?? texts(in: $0) }
    }

    private func mouse(_ type: NSEvent.EventType, _ view: NSView, _ at: NSPoint) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: view.convert(at, to: nil), modifierFlags: [], timestamp: 0,
                windowNumber: view.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
    }

    private func press(_ view: NSView, _ at: NSPoint) throws {
        view.mouseDown(with: try mouse(.leftMouseDown, view, at))
    }
    private func move(_ view: NSView, _ at: NSPoint) throws {
        view.mouseDragged(with: try mouse(.leftMouseDragged, view, at))
    }
    private func release(_ view: NSView, _ at: NSPoint) throws { view.mouseUp(with: try mouse(.leftMouseUp, view, at)) }

    private func type(_ field: NSTextField, _ text: String, then selector: Selector?) throws {
        XCTAssertTrue(field.window?.makeFirstResponder(field) == true)
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
        if let selector { editor.doCommand(by: selector) }
    }

    private static let enter = #selector(NSResponder.insertNewline(_:))

    // MARK: Effects on the outputs of a patch

    private static let patch = ModelID("00000000-0000-0000-0000-000000000001")

    /// The editor of the show's patch on its tab `tab`, drawn off screen.
    private func patchEditor(_ tab: String) async throws -> PatchEditorWindowController {
        wc.settingsWindow.presentsEditors = false
        let editor = try XCTUnwrap(wc.editPatch(Self.patch))
        await editor.editing?.value
        await assertEventually("its device's outputs") { editor.deviceRows.rows.count == 2 }
        choose(tab, in: editor)
        return editor
    }

    private func choose(_ tab: String, in editor: PatchEditorWindowController) {
        editor.tabs.selectTabViewItem(withIdentifier: tab)
        editor.window?.contentView?.layoutSubtreeIfNeeded()
    }

    /// The menus and effects of the row of `place`.
    private func row(_ place: PatchPlace, in editor: PatchEditorWindowController) throws
        -> PatchOutputRowView.Controls
    {
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        var rows = editor.deviceRows.rows
        if case .cue = place { rows = editor.cueRows.rows }
        return try XCTUnwrap(rows[place.number].controls, "its menus are made")
    }

    private func chain(_ place: PatchPlace) -> OutputChain {
        let raw = store.model?.patches.first { $0.id == Self.patch }?.raw
        return raw.flatMap { OutputChain.of($0, at: place) } ?? OutputChain()
    }

    private func pick(_ title: String, in popup: NSPopUpButton) throws {
        let item = try XCTUnwrap(popup.item(withTitle: title), "\(popup.itemTitles)")
        XCTAssertTrue(popup.isEnabled && item.isEnabled, "\(title) can be chosen")
        popup.select(item)
        _ = popup.target?.perform(popup.action, with: popup)
    }

    private func addOutputEffect(
        _ kind: String, _ place: PatchPlace, in editor: PatchEditorWindowController
    ) async throws {
        let before = chain(place).effects.count
        try pick(loc("effect.kind.\(kind)"), in: try row(place, in: editor).add.popup)
        await assertEventually("the engine holds it") { self.chain(place).effects.count == before + 1 }
    }

    /// The loudest heard on device output 1 over half a second.
    private func heard() async throws -> Float {
        try await rig.advance(0.5)
        rig.wire.resetDevicePeaks()
        for _ in 0..<5 { try await rig.advance(0.1) }
        return rig.wire.devicePeaks[Self.patch]?.first ?? 0
    }

    /// Flow 13: reverb on cue output 1 in the patch editor → a ticked tile and its window, titled with the patch
    /// and the output; two cues play through it, and its values are changed while they do; both stop → it rings
    /// on, no cue marked as ringing; the output muted → silent at once.
    func testAnEffectOnACueOutputIsSharedRingsOnAndIsSilentWhenMuted() async throws {
        let editor = try await patchEditor("cueOutputs")
        XCTAssertEqual(try row(.cue(0), in: editor).list.note.stringValue, loc("effect.none.output"))
        try await addOutputEffect("reverb", .cue(0), in: editor)
        let tile = try XCTUnwrap(try row(.cue(0), in: editor).list.rowViews.first)
        XCTAssertEqual(tile.name.stringValue, loc("effect.kind.reverb"))
        XCTAssertEqual(tile.check.state, .on)
        let effect = chain(.cue(0)).effects[0].id
        let made = try XCTUnwrap(vc.effectWindows.window(of: .output(Self.patch, .cue(0)), effect))
        XCTAssertEqual(made.window?.title, "Main \u{00B7} Cue output 1 \u{2013} " + loc("effect.kind.reverb"))
        XCTAssertTrue(wc.ownsKeys(of: made.window), "GO works with it in front")

        for cue in [Self.plain, Self.next] { _ = await store.transport(.start(cue: cue)) }
        try await rig.advance(1)
        try type(try XCTUnwrap(made.editor.controls["decay"]?.field), "8", then: Self.enter)
        try type(try XCTUnwrap(made.editor.controls["mix"]?.field), "60", then: Self.enter)
        await assertEventually("its values") {
            let effect = self.chain(.cue(0)).effects.first
            return effect?.value("decay")?.doubleValue == 8 && effect?.value("mix")?.doubleValue == 60
        }
        let playing = try await heard()
        XCTAssertGreaterThan(playing, 0.01)
        XCTAssertTrue([Self.plain, Self.next].allSatisfy { store.cueStates[$0]?.state.isActive == true })

        for cue in [Self.plain, Self.next] { _ = await store.transport(.stop(cue: cue, fadeOut: nil)) }
        try await rig.advance(0.2)
        await assertEventually("both have stopped") { !self.store.anyActive() }
        let ringing = try await heard()
        XCTAssertGreaterThan(ringing, 0.001, "it rings on")
        XCTAssertFalse([Self.plain, Self.next].contains { store.isRingingOut($0) })

        choose("routing", in: editor)
        editor.deviceMutes[0].performClick(nil)
        await assertEventually { editor.matrix.routing.deviceOutput(0).mute }
        let muted = try await heard()
        XCTAssertEqual(muted, 0)
    }

    /// Flow 14, on both sides: output 1 set to 2 channels → the menu and the second output's row say what
    /// becomes of its own effects, which can be read and not changed; one undo ends the pair; the last output
    /// cannot be paired.
    func testTwoOutputsSetToTwoChannelsGoTogetherAndTheLastCannot() async throws {
        for (tab, first, second) in [
            ("cueOutputs", PatchPlace.cue(0), PatchPlace.cue(1)), ("deviceOutputs", .device(0), .device(1)),
        ] {
            let editor = try await patchEditor(tab)
            try await addOutputEffect("reverb", first, in: editor)
            try await addOutputEffect("eq", second, in: editor)
            let popup = try row(first, in: editor).channels
            let two = String(format: loc("effect.channels.twoWith"), 2)
            await assertEventually("what a pair does") {
                popup.itemTitles.last == String(format: loc("effect.channels.keeps"), 2)
            }
            try pick(two, in: popup)
            await assertEventually("paired") { self.chain(first).channels == 2 }
            XCTAssertEqual(chain(second).effects.map(\.kind), ["eq"], "its own are kept")
            await assertEventually("and what ending it does") {
                popup.itemTitles.last == String(format: loc("effect.channels.returns"), 2)
            }

            let other = try row(second, in: editor)
            XCTAssertEqual(other.list.unusedLabel.stringValue, String(format: loc("effect.unused"), 1))
            XCTAssertFalse(other.list.unusedLabel.isHidden)
            XCTAssertFalse(other.add.popup.isEnabled || other.channels.isEnabled)
            let tile = try XCTUnwrap(other.list.rowViews.first)
            XCTAssertFalse(tile.check.isEnabled || tile.remove.isEnabled)
            XCTAssertTrue(tile.edit.isEnabled, "it can be read")
            let unused = try XCTUnwrap(
                vc.effectWindows.window(of: .output(Self.patch, second), chain(second).effects[0].id))
            XCTAssertFalse(unused.onCheck.isEnabled)
            XCTAssertEqual(unused.messageLabel.stringValue, String(format: loc("effect.unused"), 1))
            let pair = try XCTUnwrap(
                vc.effectWindows.window(of: .output(Self.patch, first), chain(first).effects[0].id))
            XCTAssertTrue(pair.window?.title.contains(first.pairTitle) == true, pair.window?.title ?? "")

            _ = await store.undo()
            await assertEventually("alone again") {
                self.chain(first).channels == 1 && tile.check.isEnabled && unused.onCheck.isEnabled
            }
            XCTAssertTrue(other.list.unusedLabel.isHidden)
            XCTAssertEqual(unused.messageLabel.stringValue, "")
            let last = try row(second, in: editor).channels
            XCTAssertEqual(last.item(withTitle: loc("effect.channels.two"))?.isEnabled, false)
            XCTAssertEqual(last.itemTitles.last, loc("effect.channels.last"))
        }
    }

    /// Tiles are dragged sideways, ticked and taken off, each one undo step, also with the patch editor in
    /// front; the count of outputs made smaller takes the effects of those that go, and their windows.
    func testAnOutputsEffectsAreOrderedTickedAndRemovedAndGoWithTheirOutput() async throws {
        let editor = try await patchEditor("cueOutputs")
        XCTAssertTrue(wc.settingsWindow.owns(try XCTUnwrap(editor.window)), "Undo acts on this workspace")
        for kind in ["eq", "delay"] { try await addOutputEffect(kind, .cue(1), in: editor) }
        let list = try row(.cue(1), in: editor).list
        await assertEventually { list.rowViews.count == 2 }
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        list.rowViews[0].check.performClick(nil)
        await assertEventually("unticked") { self.chain(.cue(1)).effects[0].isOn == false }
        let tile = list.rowViews[1]
        XCTAssertGreaterThan(tile.frame.minX, list.rowViews[0].frame.maxX, "side by side")
        for button in [tile.check, tile.edit, tile.remove] {
            XCTAssertTrue(tile.bounds.contains(button.convert(button.bounds, to: tile)), "\(button.frame)")
        }
        let from = NSPoint(x: tile.bounds.midX, y: tile.bounds.midY)
        let to = NSPoint(x: from.x - tile.frame.minX, y: from.y)
        try press(tile, from)
        try move(tile, to)
        XCTAssertTrue(tile.isHeld)
        try release(tile, to)
        await assertEventually("the order") { self.chain(.cue(1)).effects.map(\.kind) == ["delay", "eq"] }
        list.rowViews[1].remove.performClick(nil)
        await assertEventually("taken off") { self.chain(.cue(1)).effects.map(\.kind) == ["delay"] }
        _ = await store.undo()
        await assertEventually("one undo") { self.chain(.cue(1)).effects.map(\.kind) == ["delay", "eq"] }
        XCTAssertFalse(chain(.cue(1)).effects[1].isOn)

        XCTAssertFalse(vc.effectWindows.open.isEmpty)
        try type(editor.countField, "1", then: Self.enter)
        await assertEventually("one output") { editor.cueRows.rows.count == 1 }
        XCTAssertTrue(vc.effectWindows.open.isEmpty, "their windows went")
        _ = await store.undo()
        await assertEventually("with its effects") { self.chain(.cue(1)).effects.map(\.kind) == ["delay", "eq"] }
        XCTAssertTrue(vc.effectWindows.open.isEmpty)
    }

    /// The patch deleted with its editor and an effect's window open: both close. An undo brings the patch back
    /// with its effects.
    func testADeletedPatchClosesItsWindowsAndUndoBringsItsEffectsBack() async throws {
        let editor = try await patchEditor("deviceOutputs")
        try await addOutputEffect("compressor", .device(1), in: editor)
        let made = try XCTUnwrap(vc.effectWindows.open.last)
        var closed: [NSWindow] = []
        let watch = NotificationCenter.default.publisher(for: NSWindow.willCloseNotification).sink { note in
            if let window = note.object as? NSWindow { closed.append(window) }
        }
        defer { watch.cancel() }
        _ = await store.send(
            command: Command(
                .object([
                    "type": .string("remove_patch"), "id": .string(Self.patch.raw), "even_if_used": .bool(true),
                ])))
        await assertEventually("the patch is gone") { self.store.model?.patches.isEmpty == true }
        await assertEventually("both closed") {
            closed.contains { $0 === editor.window } && closed.contains { $0 === made.window }
        }
        XCTAssertTrue(vc.effectWindows.open.isEmpty)
        _ = await store.undo()
        await assertEventually("back") { self.chain(.device(1)).effects.map(\.kind) == ["compressor"] }
        XCTAssertTrue(vc.effectWindows.open.isEmpty)
    }

    /// Show Mode: an output's effects are read, window included, and not changed.
    func testShowModeLocksTheEffectsOfAPatchsOutputs() async throws {
        let editor = try await patchEditor("cueOutputs")
        try await addOutputEffect("eq", .cue(0), in: editor)
        vc.effectWindows.closeAll()
        let before = chain(.cue(0))
        await wc.requestShowMode(true)
        await assertEventually { self.store.showMode }
        let controls = try row(.cue(0), in: editor)
        let tile = try XCTUnwrap(controls.list.rowViews.first)
        await assertEventually("locked") { !tile.check.isEnabled }
        XCTAssertFalse(tile.remove.isEnabled || controls.add.popup.isEnabled || controls.channels.isEnabled)
        tile.edit.performClick(nil)
        let made = try XCTUnwrap(vc.effectWindows.open.last)
        XCTAssertFalse(made.onCheck.isEnabled)
        XCTAssertEqual(made.editor.controls["band_1.gain"]?.field.isEnabled, false)
        XCTAssertEqual(made.editor.controls["band_1.gain"]?.field.stringValue, "0.0")
        XCTAssertEqual(chain(.cue(0)), before)
    }

    /// The caret in the name of the last output while an undo takes that output back: one row goes, and what was
    /// typed is no other output's name or level.
    func testAnOutputUndoneWhileItsNameIsTypedTakesItsRowAlone() async throws {
        let editor = try await patchEditor("cueOutputs")
        try type(editor.countField, "4", then: Self.enter)
        await assertEventually { editor.cueRows.rows.count == 4 }
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        let before = store.model?.patches.first?.raw["outputs"]?.arrayValue ?? []
        try type(editor.outputNameFields[3], "-20", then: nil)
        _ = await store.undo()
        await assertEventually("two again") { editor.cueRows.rows.count == 2 }
        await editor.editing?.value
        await settle()
        XCTAssertEqual(editor.cueRows.rows.map(\.place), [.cue(0), .cue(1)])
        XCTAssertEqual(editor.cueRows.subviews.count, 2)
        XCTAssertEqual(editor.outputFields.count, 2)
        XCTAssertEqual(store.model?.patches.first?.raw["outputs"]?.arrayValue, Array(before.prefix(2)))
    }

    /// The editor made taller: the rows that come into view have their menus without a scroll.
    func testATallerEditorMakesTheMenusOfTheRowsItShows() async throws {
        let editor = try await patchEditor("cueOutputs")
        let window = try XCTUnwrap(editor.window)
        window.setContentSize(PatchEditorWindowController.minSize)
        try type(editor.countField, "12", then: Self.enter)
        await assertEventually { editor.cueRows.rows.count == 12 }
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertNil(editor.cueRows.rows[8].controls)
        window.setContentSize(NSSize(width: 640, height: 1100))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertNotNil(editor.cueRows.rows[8].controls)
    }

    /// 128 outputs: the menus and effects of the rows in view are made, and the others' as they are scrolled to.
    func testOnlyTheOutputsInViewHaveTheirMenusMade() async throws {
        let editor = try await patchEditor("cueOutputs")
        try type(editor.countField, "128", then: Self.enter)
        await assertEventually { editor.cueRows.rows.count == 128 }
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        let made = { editor.cueRows.rows.filter { $0.controls != nil }.count }
        XCTAssertLessThan(made(), 12)
        let scroll = try XCTUnwrap(editor.cueRows.enclosingScrollView)
        let end = (scroll.documentView?.frame.height ?? 0) - scroll.contentView.bounds.height
        scroll.contentView.scroll(to: NSPoint(x: 0, y: end))
        XCTAssertNotNil(editor.cueRows.rows[127].controls)
        XCTAssertLessThan(made(), 24)
    }

    /// More effects than there is room for: an entry for each output that goes without, naming the patch and the
    /// output and saying what to do; it goes with the effects.
    func testEffectsOnOutputsThereIsNoRoomForAreToldWithTheirPatchAndOutput() async throws {
        let reverb = try XCTUnwrap(store.effects?.spec("reverb"))
        let before = try XCTUnwrap(store.model?.patches.first?.raw["outputs"]?.arrayValue)
        let full = (0..<128).map { _ -> JSONValue in
            var output = before[0]
            output["effects"] = .array((0..<4).map { _ in CueEffect(new: reverb).raw })
            return output
        }
        func set(_ outputs: [JSONValue]) async {
            _ = await store.send(
                command: .setPatchProperty(Self.patch, ["type": .string("outputs"), "value": .array(outputs)]))
        }
        func rows() -> [WarningRow] {
            WarningRows.make(store: store).filter { $0.title.contains("effects on the outputs of patch") }
        }
        await set(full)
        await assertEventually("they are told") {
            try? await self.rig.advance(0.1)
            return !rows().isEmpty
        }
        let row = try XCTUnwrap(rows().last)
        XCTAssertTrue(row.title.contains("\u{201C}Main\u{201D}"), row.title)
        XCTAssertTrue(row.detail.contains("cue output ") && row.detail.contains("Main"), row.detail)
        XCTAssertEqual(rows().filter { $0.detail == row.detail }.count, 1, "told once")
        await set(before)
        await assertEventually("they go") {
            try? await self.rig.advance(0.1)
            return rows().isEmpty
        }
    }

    // MARK: Flows

    /// Flow 1: an Audio cue with no effects → the equaliser chosen in the add menu → a row, ticked, and its
    /// window; in the least window a long name shortens and the buttons stay; undo takes the row and the window.
    func testAddingAnEqualiserShowsItsRowAndWindowAndUndoTakesBothAway() async throws {
        await show(Self.plain)
        XCTAssertEqual(vc.cueEffects.list.note.stringValue, loc("effect.none"))
        XCTAssertFalse(vc.cueEffects.list.note.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(
            vc.cueEffects.addPopup.itemTitles.dropFirst().map { $0 },
            ["eq", "compressor", "delay", "reverb"].map { loc("effect.kind.\($0)") })

        try add("eq")
        await assertEventually("the engine holds it") { self.effects(Self.plain).count == 1 }
        XCTAssertEqual(names, [loc("effect.kind.eq")])
        XCTAssertEqual(rows[0].check.state, .on)
        let window = try window(Self.plain, 0)
        XCTAssertEqual(window.window?.title, "1 \u{00B7} Thunder \u{2013} " + loc("effect.kind.eq"))
        XCTAssertEqual(window.onCheck.state, .on)
        // Its boxes are whole, each on the line of its row's name.
        let field = try XCTUnwrap(window.editor.controls["band_1.freq"]?.field)
        let label = try XCTUnwrap(texts(in: window.editor).first { $0.stringValue == loc("effect.eq.row.freq") })
        let middle = { (view: NSView) in view.convert(NSPoint(x: 0, y: view.bounds.midY), to: nil).y }
        XCTAssertEqual(middle(field), middle(label), accuracy: 1)
        XCTAssertEqual(label.frame.height, label.intrinsicContentSize.height, accuracy: 1)
        XCTAssertGreaterThanOrEqual(field.frame.height, field.intrinsicContentSize.height)

        // The least window: another cue's long name is cut, its buttons whole and inside the row.
        wc.window?.setContentSize(NSSize(width: 800, height: 500))
        await show(Self.full)
        let long = rows[4]
        long.name.stringValue += " " + long.name.stringValue
        long.needsLayout = true
        long.layoutSubtreeIfNeeded()
        XCTAssertLessThan(long.name.frame.width, long.name.attributedStringValue.size().width, "the name is cut")
        for button in [long.check, long.edit, long.remove] {
            let frame = button.convert(button.bounds, to: long)
            XCTAssertTrue(long.bounds.contains(frame), "\(frame) in \(long.bounds)")
            XCTAssertGreaterThanOrEqual(frame.width + 1, button.intrinsicContentSize.width)
        }

        await show(Self.plain)
        _ = await store.undo()
        await assertEventually("the row went") { self.rows.isEmpty }
        XCTAssertTrue(effects(Self.plain).isEmpty)
        XCTAssertTrue(vc.effectWindows.open.isEmpty, "its window went with it")
    }

    /// Flow 2 (what the app does): a band dragged on the curve moves its handle and its values at every step, is
    /// one undo step, and a value is also typed; one past the range is held, one that is no number is refused.
    func testABandDraggedOnTheCurveIsSetLiveAndIsOneUndoStep() async throws {
        await show(Self.full)
        rows[0].edit.performClick(nil)
        let window = try window(Self.full, 0)
        let graph = try XCTUnwrap(window.editor.graph as? EqGraph)
        let before = effects(Self.full)[0]
        let from = graph.place(of: "band_3")
        try press(graph, from)
        for step in 1...4 {
            try move(graph, NSPoint(x: from.x + CGFloat(step) * 5, y: from.y - CGFloat(step) * 12))
            await settle()
        }
        let to = NSPoint(x: from.x + 20, y: from.y - 48)
        try release(graph, to)
        await assertEventually("the engine holds where it was let go") {
            _ = await self.vc.effectEdits.settle()
            return self.effects(Self.full)[0] == self.vc.effectEdits.effects(of: Self.full)[0]
        }
        let gain = try XCTUnwrap(effects(Self.full)[0].value("band_3.gain")?.doubleValue)
        XCTAssertLessThan(gain, 5)
        XCTAssertEqual(graph.place(of: "band_3").y, to.y, accuracy: 1, "the handle is under the pointer")
        XCTAssertEqual(
            window.editor.controls["band_3.gain"]?.field.stringValue, EffectText.number(gain, unit: "db"),
            "its box shows the same")
        _ = await store.undo()
        await assertEventually("one undo takes the whole drag back") { self.effects(Self.full)[0] == before }
        XCTAssertEqual(graph.place(of: "band_3").y, from.y, accuracy: 0.5, "and the handle")

        let field = try XCTUnwrap(window.editor.controls["band_1.freq"]?.field)
        try type(field, "1.2k", then: Self.enter)
        await assertEventually { self.effects(Self.full)[0].value("band_1.freq")?.doubleValue == 1200 }
        XCTAssertEqual(field.stringValue, "1200")
        try type(field, "90000", then: Self.enter)
        await assertEventually { self.effects(Self.full)[0].value("band_1.freq")?.doubleValue == 20_000 }
        try type(field, "loud", then: Self.enter)
        XCTAssertEqual(field.stringValue, "20000", "put back")
        XCTAssertEqual(
            window.messageLabel.stringValue,
            String(format: loc("effect.value.invalid"), loc("effect.param.eq.band_1.freq")))
    }

    /// Flow 3 (what the app does): two effects → the second dragged above the first, one unticked; the order and
    /// the tick are the engine's, each one undo step; a row dropped where it was sends nothing.
    func testAnEffectIsUntickedAndDraggedAboveAnotherEachInOneStep() async throws {
        await show(Self.full)
        let ids = effects(Self.full).map(\.id)
        rows[0].check.performClick(nil)
        await assertEventually("unticked") { self.effects(Self.full)[0].isOn == false }
        XCTAssertEqual(rows[0].check.state, .off)

        let row = rows[1]
        let middle = NSPoint(x: row.bounds.midX, y: row.bounds.midY)
        try press(row, middle)
        try move(row, NSPoint(x: middle.x, y: middle.y + 45))
        XCTAssertTrue(row.isHeld, "drawn as held")
        try release(row, NSPoint(x: middle.x, y: middle.y + 45))
        await assertEventually("the order") { self.effects(Self.full).map(\.id) == [ids[1], ids[0]] + ids[2...] }
        XCTAssertEqual(names.first, loc("effect.kind.compressor"))
        XCTAssertFalse(row.isHeld)
        _ = await store.undo()
        await assertEventually("one undo") { self.effects(Self.full).map(\.id) == ids }
        XCTAssertEqual(effects(Self.full)[0].isOn, false, "the tick was a step of its own")

        let sent = undoable
        try press(rows[2], middle)
        try move(rows[2], NSPoint(x: middle.x, y: middle.y + 6))
        try release(rows[2], NSPoint(x: middle.x, y: middle.y + 6))
        XCTAssertEqual(undoable, sent, "dropped where it was")

        // Saved, closed and opened again: the order, the ticks and the settings are what they were.
        _ = await store.redo()
        await assertEventually { self.effects(Self.full).map(\.id) == [ids[1], ids[0]] + ids[2...] }
        let held = effects(Self.full)
        guard case .success = await store.save(), let path = store.document?.path else { return XCTFail("not saved") }
        let engine = rig.testEngine
        let doc = rig.doc
        _ = await engine.app.send({ .close(id: $0, doc: doc, discardChanges: true) })
        close()
        rig = Rig(engine: engine, workspace: try await engine.open(path: path))
        let connected = await rig.connect()
        XCTAssertTrue(connected)
        XCTAssertEqual(effects(Self.full), held)
    }

    /// Flow 8 (what the app does): a Fade aimed at a cue with effects lists them unticked and is broken; one
    /// ticked, the target's settings taken, one value changed: the Fade holds them and the target is as it was.
    /// A target with none says so; an effect the target lost marks the Fade and says why.
    func testAFadeListsItsTargetsEffectsTakesTheirSettingsAndSaysWhenOneIsGone() async throws {
        await show(Self.fade, tab: "fadeAudioFx")
        let target = effects(Self.full)
        XCTAssertEqual(fadeRows.map(\.row.id), target.map(\.id), "the target's, in its order")
        XCTAssertEqual(fadeRows.map(\.check.state), Array(repeating: .off, count: 5))
        XCTAssertTrue(fadeRows.allSatisfy(\.remove.isHidden))

        fadeRows[0].check.performClick(nil)
        await assertEventually("the Fade's own entry") { self.effects(Self.fade).first?.isOn == true }
        XCTAssertEqual(effects(Self.fade)[0].id, target[0].id)
        XCTAssertEqual(effects(Self.fade)[0].value("band_3.gain")?.doubleValue, 0, "at the default")

        vc.fadeRate.takeButton.performClick(nil)
        await assertEventually("the target's settings") {
            self.effects(Self.fade).first?.value("band_3.gain")?.doubleValue == 5
        }
        XCTAssertEqual(effects(Self.fade).map(\.isOn), [true, false, false, false], "the ticks stay")
        fadeRows[0].edit.performClick(nil)
        let window = try window(Self.fade, 0)
        XCTAssertEqual(window.onCheck.title, loc("effect.window.fades"))
        try type(try XCTUnwrap(window.editor.controls["band_3.gain"]?.field), "-9", then: Self.enter)
        await assertEventually { self.effects(Self.fade)[0].value("band_3.gain")?.doubleValue == -9 }
        XCTAssertEqual(effects(Self.full), target, "the target's own are untouched")

        // The effect is taken off the target: the Fade says so, and its window goes.
        _ = await store.send(
            command: Command(
                .object([
                    "type": .string("set_cue_property"), "id": .string(Self.full.raw),
                    "property": EffectEdit.remove(target[0].id).property(in: .sound),
                ])))
        await assertEventually("the Fade is broken by it") {
            (self.store.problems[Self.fade] ?? []).contains { $0.type == "effect_missing" }
        }
        XCTAssertTrue(vc.effectWindows.open.isEmpty)
        let gone = try XCTUnwrap(fadeRows.last)
        XCTAssertTrue(gone.trouble.stringValue == loc("fade.effects.gone"))
        XCTAssertFalse(gone.remove.isHidden, "it can be taken off the Fade")
        gone.remove.performClick(nil)
        await assertEventually { !self.effects(Self.fade).contains { $0.id == target[0].id } }

        await show(Self.fadeOfPlain, tab: "fadeAudioFx")
        XCTAssertTrue(fadeRows.isEmpty)
        XCTAssertFalse(vc.fadeRate.note.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(vc.fadeRate.note.stringValue, loc("inspector.audioFx.none"))
        XCTAssertFalse(vc.fadeRate.takeButton.isEnabled)
    }

    /// Flow 9: a Mic cue has the same tab, and an effect added there is the cue's. (A Video cue's is in `VideoSoundTests`.)
    func testAMicCueHasTheSameEffectsTab() async throws {
        await show(Self.mic)
        XCTAssertEqual(names, [loc("effect.kind.eq")])
        try add("compressor")
        await assertEventually { self.effects(Self.mic).map(\.kind) == ["eq", "compressor"] }
    }

    /// Flow 10: several cues selected have no effects tab. Show Mode coming on in the middle of a drag lets go of
    /// it: what follows of that press changes nothing, and the window can be read, not changed.
    func testSeveralCuesHaveNoEffectsTabAndShowModeLetsGoOfADragUnderWay() async throws {
        await show(Self.full)
        rows[3].edit.performClick(nil)
        let window = try window(Self.full, 3)
        wc.cueList.selectAsUser([Self.plain, Self.full])
        await assertEventually("no such tab") { !self.tabs.contains("audioFx") }
        await show(Self.full)

        let mix = try XCTUnwrap(window.editor.controls["mix"])
        let middle = mix.slider.bounds.midY
        try press(mix.slider, NSPoint(x: mix.slider.knobX, y: middle))
        try move(mix.slider, NSPoint(x: mix.slider.knobX + 30, y: middle))
        await assertEventually { (self.effects(Self.full)[3].value("mix")?.doubleValue ?? 0) > 35 }
        await wc.requestShowMode(true)
        await assertEventually { self.wc.isShowMode }
        XCTAssertFalse(mix.slider.isDragging, "the drag let go")
        let held = effects(Self.full)
        let sent = undoable
        try move(mix.slider, NSPoint(x: 5, y: middle))
        try release(mix.slider, NSPoint(x: 5, y: middle))
        XCTAssertEqual(undoable, sent, "nothing more was sent")
        XCTAssertEqual(effects(Self.full), held)
        for control in [mix.slider.isEnabled, mix.field.isEnabled, window.onCheck.isEnabled] { XCTAssertFalse(control) }
        XCTAssertEqual(
            mix.field.stringValue, EffectText.number(held[3].value("mix")?.doubleValue ?? 0, unit: "percent"))
        XCTAssertTrue(rows.allSatisfy { !$0.check.isEnabled && !$0.remove.isEnabled })
        XCTAssertFalse(vc.cueEffects.addPopup.isEnabled)
    }

    /// A value typed and not entered is taken as the window closes; the window of a cue that is deleted goes, and
    /// the workspace closing takes the rest.
    func testATypedValueIsTakenAsItsWindowClosesAndAWindowGoesWithItsCue() async throws {
        await show(Self.full)
        rows[2].edit.performClick(nil)
        rows[1].edit.performClick(nil)
        XCTAssertEqual(vc.effectWindows.open.count, 2)
        let delay = try window(Self.full, 2)
        try type(try XCTUnwrap(delay.editor.controls["time"]?.field), "500", then: nil)
        delay.window?.close()
        await assertEventually { self.effects(Self.full)[2].value("time")?.doubleValue == 500 }
        XCTAssertEqual(vc.effectWindows.open.count, 1)

        await show(Self.short)
        rows[0].edit.performClick(nil)
        XCTAssertEqual(vc.effectWindows.open.count, 2)
        _ = await store.send(command: .removeCue(Self.full))
        await assertEventually("the deleted cue's window went") {
            self.vc.effectWindows.open.map(\.cue) == [Self.short]
        }
        wc.window?.close()
        XCTAssertTrue(vc.effectWindows.open.isEmpty)
    }

    /// Copied between cues: a cue's effects are a property of Paste Cue Properties, with their settings and ids.
    func testEffectsArePastedFromOneCueToAnother() async throws {
        let from = try XCTUnwrap(store.model?.cue(Self.full))
        let to = try XCTUnwrap(store.model?.cue(Self.plain))
        let offered = PasteProperty.offered(from: from, to: [to], media: store.mediaDurations, model: store.model)
        XCTAssertEqual(offered.last?.category, .audioEffects)
        let fade = try XCTUnwrap(store.model?.cue(Self.fade))
        XCTAssertFalse(PasteProperty.audioEffects.applies(from: from, to: fade, media: store.mediaDurations))
        let command = try XCTUnwrap(
            Command.transaction(
                PasteProperty.commands([.audioEffects], from: from, to: [to], media: store.mediaDurations)))
        guard case .success = await store.send(command: command) else { return XCTFail("pasted") }
        XCTAssertEqual(effects(Self.plain), effects(Self.full))
    }

    /// The curve drawn is the one the engine's filters make: a bell and a shelf reach their gain, a cut is 3 dB
    /// down at its frequency.
    func testTheDrawnCurveIsTheFiltersOwn() throws {
        let spec = try XCTUnwrap(store.effects?.spec("eq"))
        var effect = CueEffect(new: spec)
        XCTAssertEqual(EqResponse(effect, spec: spec).db(at: 1000), 0, accuracy: 1e-9)
        effect.set("band_2.on", .bool(true))
        effect.set("band_2.gain", .double(-12))
        XCTAssertEqual(EqResponse(effect, spec: spec).db(at: 800), -12, accuracy: 0.001)
        effect.set("band_2.on", .bool(false))
        effect.set("low_shelf.on", .bool(true))
        effect.set("low_shelf.gain", .double(6))
        XCTAssertEqual(EqResponse(effect, spec: spec).db(at: 20), 6, accuracy: 0.1)
        XCTAssertEqual(EqResponse(effect, spec: spec).db(at: 15_000), 0, accuracy: 0.05)
        effect.set("low_shelf.on", .bool(false))
        for slope in [12.0, 24] {
            effect.set("high_pass.on", .bool(true))
            effect.set("high_pass.slope", .double(slope))
            XCTAssertEqual(EqResponse(effect, spec: spec).db(at: 80), -3.01, accuracy: 0.05, "\(slope)")
        }
    }

    // MARK: Heard

    /// The loudest the first device output gets in `seconds`, a tenth after now (the test tone is at 440 Hz).
    private func heard(_ seconds: Double = 0.3) async throws -> Float {
        try await rig.advance(0.1)
        rig.wire.resetDevicePeaks()
        try await rig.advance(seconds)
        return rig.wire.devicePeaks.values.compactMap(\.first).max() ?? 0
    }

    private func transport(_ action: TransportAction) async {
        if case .failure(let e) = await store.transport(action) { XCTFail("\(action): \(e)") }
    }

    private func mark(_ cue: ModelID) -> CueStateStyle { store.stateMark(cue).style }
    private static let running = CueStateStyle.style(for: .running)

    /// Flow 2: the cue plays → a band at its tone turned down 12 dB in the window → the output falls as much
    /// within a moment and the cue plays on. Flow 3: the tick off → back as it was, no gap.
    func testABandTurnedDownWhileTheCuePlaysIsHeardAndTheTickTakesItOut() async throws {
        await show(Self.plain)
        try add("eq")
        await assertEventually { self.effects(Self.plain).count == 1 }
        await transport(.start(cue: Self.plain))
        let flat = try await heard()
        XCTAssertGreaterThan(flat, 0.01)
        let band = try window(Self.plain, 0).editor.controls
        band["band_2.on"]?.tick.performClick(nil)
        try type(try XCTUnwrap(band["band_2.freq"]?.field), "440", then: Self.enter)
        try type(try XCTUnwrap(band["band_2.gain"]?.field), "-12", then: Self.enter)
        await assertEventually { self.effects(Self.plain)[0].value("band_2.gain")?.doubleValue == -12 }
        let cut = try await heard()
        XCTAssertEqual(20 * log10(cut / flat), -12, accuracy: 0.5)
        XCTAssertEqual(mark(Self.plain), Self.running)

        rows[0].check.performClick(nil)
        await assertEventually { self.effects(Self.plain)[0].isOn == false }
        let bypassed = try await heard()
        XCTAssertEqual(20 * log10(bypassed / flat), 0, accuracy: 0.2)
    }

    /// Flow 4: a cue with a reverb stopped → its time stands in a tinted cell and its row has the ringing mark
    /// while the sound falls; started again it shows as running beside the old tail; ended by itself it rings
    /// too, and the mark goes once it is silent.
    func testAStoppedCueShowsTheTailMarkWhileItRingsAndThenNone() async throws {
        let node = try XCTUnwrap(wc.cueList.nodes[Self.short])
        await transport(.start(cue: Self.short))
        let played = try await heard(0.9)
        await assertEventually("it plays") { self.store.progress[Self.short]?.elapsed ?? 0 > 0.9 }
        await transport(.stop(cue: Self.short, fadeOut: nil))
        try await rig.advance(0.3)
        await assertEventually("it rings") { self.mark(Self.short) == .tailing }
        let bar = try XCTUnwrap(wc.cueList.durationProgress(node))
        XCTAssertEqual(bar.fraction, 0.5, accuracy: 0.05, "where it stopped")
        XCTAssertEqual(bar.colour, MarkColour.caution)
        let stood = wc.cueList.durationText(node)
        XCTAssertNotEqual(stood, CueTime.running(2))
        XCTAssertFalse(store.anyPlaying(), "it does not count as running")
        let ringing = try await heard()
        XCTAssertGreaterThan(ringing, 0.0001)
        XCTAssertLessThan(ringing, played)
        XCTAssertEqual(wc.cueList.durationText(node), stood, "the time stands")

        await transport(.start(cue: Self.short))
        try await rig.advance(0.2)
        await assertEventually("afresh beside its tail") { self.mark(Self.short) == Self.running }
        try await rig.advance(2.2)
        await assertEventually("its file ended") { self.mark(Self.short) == .tailing }
        try await rig.advance(12)
        await assertEventually("silent") { self.mark(Self.short) == .style(for: .idle) }
        XCTAssertNil(wc.cueList.durationProgress(node))
        XCTAssertEqual(wc.cueList.durationText(node), CueTime.running(2))
        let silent = try await heard()
        XCTAssertLessThan(silent, 0.0001)
    }

    /// Flow 5: a cue with a reverb set to auto-follow → its file ends → the next cue starts there and then, and the
    /// first rings on under it. Flow 7: a looping cue with a delay paused → its echoes die away and its time stands
    /// still; resumed, it plays on from there.
    func testTheNextCueStartsAtTheFilesEndAndAPausedCuesEchoesDieAway() async throws {
        _ = await store.send(command: .setProperty(Self.short, .continueMode("auto_follow")))
        await transport(.start(cue: Self.short))
        try await rig.advance(1.9)
        XCTAssertEqual(mark(Self.next), .style(for: .idle), "not before the file's end")
        try await rig.advance(0.4)
        await assertEventually("the next plays, the first rings") {
            self.mark(Self.next) == Self.running && self.mark(Self.short) == .tailing
        }
        await transport(.hardStopAll)
        try await rig.advance(0.1)

        await show(Self.plain)
        try add("delay")
        await assertEventually { self.effects(Self.plain).count == 1 }
        await transport(.start(cue: Self.plain))
        let playing = try await heard()
        await transport(.pause(cue: Self.plain))
        let echoing = try await heard(0.4)
        XCTAssertGreaterThan(echoing, 0.001, "its echoes sound")
        let node = try XCTUnwrap(wc.cueList.nodes[Self.plain])
        let stood = wc.cueList.durationText(node)
        try await rig.advance(20)
        let still = try await heard()
        XCTAssertLessThan(still, 0.0001, "they have died away")
        XCTAssertEqual(mark(Self.plain), .style(for: .paused))
        XCTAssertEqual(wc.cueList.durationText(node), stood, "its time stands")
        await transport(.resume(cue: Self.plain))
        let again = try await heard()
        XCTAssertEqual(20 * log10(again / playing), 0, accuracy: 6)
        XCTAssertEqual(mark(Self.plain), Self.running)
    }

    /// Flow 6: Hard Stop on a ringing cue silences it and takes its mark at once; a panic while it plays leaves
    /// nothing ringing; a panic with only a tail left silences that too. Flow 12: so does a lost device, and
    /// nothing sounds when it is back.
    func testHardStopPanicAndALostDeviceLeaveNothingRinging() async throws {
        func ring() async throws {
            await transport(.start(cue: Self.short))
            try await rig.advance(1)
            await transport(.stop(cue: Self.short, fadeOut: nil))
            try await rig.advance(0.3)
            await assertEventually("it rings") { self.mark(Self.short) == .tailing }
        }
        try await ring()
        await transport(.hardStop(cue: Self.short))
        let cut = try await heard()
        XCTAssertLessThan(cut, 0.0001)
        await assertEventually("its mark went") { self.store.tailing.isEmpty }

        await transport(.start(cue: Self.short))
        try await rig.advance(0.5)
        await transport(.panic)
        try await rig.advance(3.2)
        let panicked = try await heard()
        XCTAssertLessThan(panicked, 0.0001)
        XCTAssertTrue(store.tailing.isEmpty)

        try await ring()
        await transport(.panic)
        try await rig.advance(3.2)
        await assertEventually("the tail alone is panicked") { self.store.tailing.isEmpty }

        try await ring()
        guard case .success = await rig.testEngine.request(.loseDevice()) else { return XCTFail("lose_device") }
        try await rig.advance(0.5)
        await assertEventually("lost with its device") { self.store.tailing.isEmpty }
        guard case .success = await rig.testEngine.request(.restoreDevice()) else { return XCTFail("restore_device") }
        try await rig.advance(3)
        let back = try await heard()
        XCTAssertLessThan(back, 0.0001, "nothing until GO")
    }

    /// Flow 8, heard: a Fade ticked for its target's equaliser and set to cut the tone → GO → it glides down over
    /// the Fade's time; the window of the target goes on showing what is stored.
    func testAFadeGlidesABandOfItsTarget() async throws {
        await show(Self.plain)
        try add("eq")
        await assertEventually { self.effects(Self.plain).count == 1 }
        await show(Self.fadeOfPlain, tab: "fadeAudioFx")
        await assertEventually { self.fadeRows.count == 1 }
        fadeRows[0].check.performClick(nil)
        await assertEventually { self.effects(Self.fadeOfPlain).first?.isOn == true }
        fadeRows[0].edit.performClick(nil)
        let band = try window(Self.fadeOfPlain, 0).editor.controls
        band["band_2.on"]?.tick.performClick(nil)
        try type(try XCTUnwrap(band["band_2.freq"]?.field), "440", then: Self.enter)
        try type(try XCTUnwrap(band["band_2.gain"]?.field), "-12", then: Self.enter)
        await assertEventually { self.effects(Self.fadeOfPlain)[0].value("band_2.gain")?.doubleValue == -12 }

        await transport(.start(cue: Self.plain))
        let flat = try await heard()
        await transport(.start(cue: Self.fadeOfPlain))
        try await rig.advance(1.4)
        let midway = 20 * log10(try await heard(0.1) / flat)
        XCTAssertLessThan(midway, -1)
        XCTAssertGreaterThan(midway, -11)
        try await rig.advance(2)
        let end = 20 * log10(try await heard() / flat)
        XCTAssertEqual(end, -12, accuracy: 0.5)
        XCTAssertEqual(effects(Self.plain)[0].value("band_2.gain")?.doubleValue, 0, "stored as it was")
    }

    // MARK: The keys with an effect window in front

    /// The whole app on the rig's engine, its windows on the screen; `key` is the window the keys go to.
    private func startApp(over wire: any EngineTransport = WebSocketTransport()) async throws
        -> WorkspaceWindowController
    {
        let url = try XCTUnwrap(rig.realEngine).infoURL
        let session = EngineSession(
            transport: wire, infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        let made = AppController(session: session, scheduler: ManualScheduler())
        app = made
        made.alerts = ScriptedAlerts()
        made.keyWindow = { [unowned self] in key }
        made.isTextEditing = { [unowned self] in (key?.firstResponder as? NSText)?.isEditable == true }
        session.start()
        let doc = rig.doc
        await assertEventually("the app shows the show") {
            made.windows[doc]?.store.model != nil && made.windows[doc]?.cueList.listID != nil
        }
        let front = try XCTUnwrap(made.windows[doc])
        front.window?.makeKeyAndOrderFront(nil)
        key = front.window
        return front
    }

    private func keyDown(_ characters: String, _ code: UInt16, in window: NSWindow?) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window?.windowNumber ?? 0, context: nil, characters: characters,
                charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code))
    }

    /// A key as the app gets it: its key monitor first, then the window in front.
    private func stroke(_ characters: String, _ code: UInt16) throws {
        let event = try keyDown(characters, code, in: key)
        if let left = app?.handleKeyDown(event) { key?.sendEvent(left) }
    }

    private func space() throws { try stroke(" ", 49) }
    private func escape() throws { try stroke("\u{1B}", 53) }

    private var caret: Bool { key?.firstResponder is NSText }

    private func openEffect(_ kind: String, of cue: ModelID, in front: WorkspaceWindowController) async throws
        -> EffectWindowController
    {
        let inspector = front.inspector
        front.cueList.selectAsUser([cue])
        await assertEventually("the inspector shows it") { inspector.cue?.id == cue }
        inspector.tabView.selectTabViewItem(withIdentifier: "audioFx")
        let popup = inspector.cueEffects.addPopup
        popup.selectItem(at: popup.indexOfItem(withTitle: loc("effect.kind.\(kind)")))
        _ = popup.target?.perform(popup.action, with: popup)
        await assertEventually("the engine holds it") { CueEffect.list(of: front.store.model?.cue(cue)).count == 1 }
        await assertEventually { !inspector.effectWindows.open.isEmpty }
        let made = try XCTUnwrap(inspector.effectWindows.open.last)
        made.window?.contentView?.layoutSubtreeIfNeeded()
        key = made.window
        return made
    }

    private func drag(_ slider: EffectSlider) throws {
        let from = NSPoint(x: slider.knobX, y: slider.bounds.midY)
        try press(slider, from)
        try move(slider, NSPoint(x: from.x + 20, y: from.y))
        try release(slider, NSPoint(x: from.x + 20, y: from.y))
    }

    func testTheTransportKeysAndCueHotkeysActFromAnEffectWindow() async throws {
        let front = try await startApp()
        let other = try await XCTUnwrap(rig.realEngine).open("Effects")
        await assertEventually("a second workspace") { self.app?.windows[other]?.store.model != nil }
        let second = try XCTUnwrap(app?.windows[other])
        front.window?.makeKeyAndOrderFront(nil)
        key = front.window
        _ = await front.store.send(
            command: .setProperty(Self.next, .triggers(hotkey: KeyChord("x").hotkeyJSON, enabled: true)))
        await assertEventually { front.store.model?.cueHotkeys.isEmpty == false }
        let list = try XCTUnwrap(front.cueList.listID)
        let window = try await openEffect("reverb", of: Self.plain, in: front)
        XCTAssertEqual(window.window?.isVisible, true)
        XCTAssertFalse(caret, "no box has the caret as the window opens")

        // Each GO moves the standby on by exactly one cue.
        var head = 1
        func go(_ after: String) async throws {
            try space()
            head += 1
            await assertEventually("GO \(after)") { front.store.engineHeads[list] == Self.id(head) }
            try await rig.advance(0.1)
            await settle()
            XCTAssertEqual(front.store.engineHeads[list], Self.id(head), "one GO \(after)")
        }
        try await go("as the window opens")

        let mix = try XCTUnwrap(window.editor.controls["mix"])
        try type(mix.field, "40", then: Self.enter)
        XCTAssertFalse(caret, "Return leaves no box with the caret")
        try await go("after Return")

        try drag(mix.slider)
        XCTAssertFalse(caret)
        try await go("after a slider drag")

        // A box being typed in keeps its keys; the tick beside it takes what was typed and the keys.
        try type(mix.field, "45", then: nil)
        let typed = front.store.engineHeads[list]
        try space()
        await settle()
        XCTAssertEqual(front.store.engineHeads[list], typed, "Space types")
        try type(mix.field, "45", then: nil)
        window.onCheck.performClick(nil)
        XCTAssertFalse(caret, "a tick leaves no box with the caret")
        await assertEventually { CueEffect.list(of: front.store.model?.cue(Self.plain)).first?.isOn == false }
        XCTAssertEqual(CueEffect.list(of: front.store.model?.cue(Self.plain))[0].value("mix")?.doubleValue, 45)
        try await go("after the tick")

        // Resume All's key (this show gives Pause All none). Device time goes on as each state is waited for.
        _ = await front.store.transport(.pauseAll)
        await assertEventually("all paused") {
            try? await self.rig.advance(0.05)
            return front.store.anyPaused() && !front.store.anyPlaying()
        }
        try stroke("]", 30)
        await assertEventually("Resume All") {
            try? await self.rig.advance(0.05)
            return !front.store.anyPaused() && front.store.anyPlaying()
        }
        XCTAssertFalse(front.store.cueStates[Self.next]?.state.isActive == true)
        try stroke("x", 7)
        await assertEventually("the cue's hotkey") { front.store.cueStates[Self.next]?.state.isActive == true }
        XCTAssertFalse(second.store.anyActive(), "the other workspace's cues stay still")

        // Esc in a box ends the typing; with no box active it is the panic.
        try type(mix.field, "90", then: nil)
        try escape()
        XCTAssertFalse(caret)
        await assertEventually("Esc panics") { front.store.cueStates.values.contains { $0.state == .stopping } }
        try escape()
        try await rig.advance(0.2)
        await assertEventually("a second Esc stops") { !front.store.anyActive() }
    }

    func testSpaceIsGOFromAnEffectWindowInShowMode() async throws {
        let front = try await startApp()
        let window = try await openEffect("delay", of: Self.plain, in: front)
        try type(try XCTUnwrap(window.editor.controls["time"]?.field), "300", then: nil)
        await front.requestShowMode(true)
        await assertEventually { front.isShowMode }
        XCTAssertFalse(caret)
        try space()
        await assertEventually("GO in Show Mode") { front.store.anyPlaying() }
    }

    /// A value typed in an effect's window and not entered, then Save → the cue has it and the caret is still in
    /// the box: the next Space is no GO.
    func testSaveTakesAValueTypedInAnEffectWindowAndLeavesTheCaretThere() async throws {
        let front = try await startApp()
        let window = try await openEffect("reverb", of: Self.plain, in: front)
        try type(try XCTUnwrap(window.editor.controls["mix"]?.field), "40", then: nil)
        let saved = await app?.saveWorkspace(front.store)
        XCTAssertEqual(saved, true)
        XCTAssertEqual(CueEffect.list(of: front.store.model?.cue(Self.plain)).first?.value("mix")?.doubleValue, 40)
        XCTAssertTrue(caret)
        try space()
        await settle()
        XCTAssertFalse(front.store.anyPlaying())
    }

    /// A value typed in an output effect's window that is not taken, by the app (no number) or by the engine (the
    /// effect was removed by another client a moment before, so its window goes before the refusal comes), then
    /// Save → the window, or the footer, says why and nothing is saved.
    func testSaveStopsAtAValueRefusedInAnOutputEffectsWindow() async throws {
        let wire = WireTap()
        let front = try await startApp(over: wire)
        let saves = { wire.requestCount { if case .save = $0 { return true } else { return false } } }
        let holder = EffectHolder.output(Self.patch, .cue(0))
        XCTAssertNotNil(front.inspector.effectWindows.add("reverb", to: holder))
        await assertEventually { self.chain(.cue(0)).effects.count == 1 }
        let window = try XCTUnwrap(front.inspector.effectWindows.open.last)
        let mix = try XCTUnwrap(window.editor.controls["mix"]?.field)

        try type(mix, "loud", then: nil)
        let afterNoNumber = await app?.saveWorkspace(front.store)
        XCTAssertEqual(afterNoNumber, false)
        XCTAssertFalse(window.messageLabel.stringValue.isEmpty)

        front.footer.showNotice("")
        wire.holdModel = true
        vc.effectEdits.send([.remove(chain(.cue(0)).effects[0].id)], to: holder)
        await assertEventually { self.chain(.cue(0)).effects.isEmpty }
        try type(mix, "40", then: nil)
        wire.holdResults = true
        let saving = Task { await app?.saveWorkspace(front.store) }
        await assertEventually("the edit is answered") {
            wire.heldResults { if case .command = $0 { return true } else { return false } } == 1
        }
        wire.holdModel = false
        wire.holdResults = false
        wire.releaseResults()
        let afterRefusal = await saving.value
        XCTAssertEqual(afterRefusal, false)
        XCTAssertTrue(front.inspector.effectWindows.open.isEmpty, "its window went with the effect")
        let why = String(format: loc("inspector.refused"), "")
        XCTAssertTrue(front.footer.noticeLabel.stringValue.hasPrefix(why), front.footer.noticeLabel.stringValue)
        XCTAssertFalse(front.footer.noticeLabel.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(saves(), 0)
    }

    /// Esc in a value box puts the stored value back, in the box as in the slider, and it stays so.
    func testEscPutsAValueBoxBack() async throws {
        await show(Self.full)
        for (row, key, text) in [
            (0, "band_2.freq", "440"), (1, "threshold", "-7"), (2, "time", "900"), (3, "mix", "90"),
        ] {
            rows[row].edit.performClick(nil)
            let window = try window(Self.full, row)
            let box = try XCTUnwrap(window.editor.controls[key]?.field)
            let before = box.stringValue
            XCTAssertNotEqual(before, text)
            // The keys themselves, as the window takes them: each digit, then Esc.
            XCTAssertTrue(window.window?.makeFirstResponder(box) == true)
            (box.currentEditor() as? NSTextView)?.selectAll(nil)
            for character in text { window.window?.sendEvent(try keyDown(String(character), 0, in: window.window)) }
            // A turn between the keys, as at a keyboard: the window is laid out and drawn with the text in it.
            await settle()
            window.window?.contentView?.layoutSubtreeIfNeeded()
            window.window?.displayIfNeeded()
            _ = box.intrinsicContentSize
            window.window?.sendEvent(try keyDown("\u{1B}", 53, in: window.window))
            XCTAssertEqual(box.stringValue, before, key)
            XCTAssertFalse(window.window?.firstResponder is NSText)
            window.commitTyping()
            XCTAssertEqual(box.stringValue, before, key)
        }
        _ = await vc.effectEdits.settle()
        XCTAssertEqual(undoable, 0, "nothing was sent")
    }

    func testAThousandsSeparatorIsNotReadAsADecimalPoint() async throws {
        let english = Locale(identifier: "en_US")
        let german = Locale(identifier: "de_DE")
        XCTAssertEqual(EffectText.typed("1,500", locale: english), 1500)
        XCTAssertEqual(EffectText.typed("-12,000.5 Hz", locale: english), -12_000.5)
        XCTAssertNil(EffectText.typed("1,500", locale: german), "a thousand and a half are both too likely")
        XCTAssertEqual(EffectText.typed("1,5", locale: german), 1.5)
        XCTAssertEqual(EffectText.typed("0,125", locale: german), 0.125)
        XCTAssertEqual(EffectText.typed("1,5k", locale: english), 1500)

        await show(Self.full)
        rows[1].edit.performClick(nil)
        let window = try window(Self.full, 1)
        let box = try XCTUnwrap(window.editor.controls["release"]?.field)
        let before = box.stringValue
        try type(box, "1,500", then: Self.enter)
        if Locale.current.groupingSeparator == "," {
            await assertEventually { self.effects(Self.full)[1].value("release")?.doubleValue == 1500 }
        } else {
            XCTAssertEqual(box.stringValue, before)
            XCTAssertFalse(window.messageLabel.stringValue.isEmpty)
        }
    }

    /// With only a tail sounding, the row's Panic is offered and silences it.
    func testTheRowMenusPanicSilencesATail() async throws {
        let front = try await startApp()
        _ = await front.store.transport(.start(cue: Self.short))
        try await rig.advance(1)
        _ = await front.store.transport(.stop(cue: Self.short, fadeOut: nil))
        try await rig.advance(0.3)
        await assertEventually("it rings") { front.store.isRingingOut(Self.short) }
        let menu = NSMenu()
        let node = try XCTUnwrap(front.cueList.node(Self.short))
        front.cueList.prepareRowMenu(menu, row: front.cueList.outlineView.row(forItem: node))
        let panic = try XCTUnwrap(menu.items.first { $0.title == loc("cuelist.menu.panic") })
        XCTAssertTrue(panic.isEnabled)
        XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(panic.action), to: panic.target, from: panic))
        await settle()
        // The clock moves on another connection: not before the engine has the panic.
        await assertEventually("the panic is answered") { !front.store.client.awaitsPress }
        try await rig.advance(5)
        await assertEventually("silent") { !front.store.isRingingOut(Self.short) }
    }

    func testTheCeilingIsGreyWithTheLimiterOff() async throws {
        let front = try await startApp()
        let window = try await openEffect("compressor", of: Self.plain, in: front)
        let ceiling = try XCTUnwrap(window.editor.controls["ceiling"])
        let limiter = try XCTUnwrap(window.editor.controls["limiter_on"])
        XCTAssertFalse(ceiling.slider.isEnabled, "a new compressor has its limiter off")
        XCTAssertFalse(ceiling.field.isEnabled)
        limiter.tick.performClick(nil)
        await assertEventually("live") { ceiling.slider.isEnabled && ceiling.field.isEnabled }
        limiter.tick.performClick(nil)
        await assertEventually("grey again") { !ceiling.slider.isEnabled && !ceiling.field.isEnabled }
    }

    /// The notice of a cue whose effects were late has the app's words, not the engine's.
    func testTheLateEffectsNoticeHasItsWords() throws {
        let message = try ServerMessage.decode(
            #"{"type":"warnings","warnings":[{"type":"notice","code":"effects_late","message":"engine text"}]}"#)
        guard case .warnings(let list) = message else { return XCTFail("warnings") }
        XCTAssertEqual(
            ProblemText.warning(try XCTUnwrap(list.first), label: { $0.raw }), loc("warning.notice.effects_late"))
        XCTAssertNotEqual(loc("warning.notice.effects_late"), "warning.notice.effects_late")
    }
}
