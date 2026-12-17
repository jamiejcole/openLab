// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The label arithmetic of a Timecode cue (CT-33), as the engine counts frames.
final class TimecodeSpecTests: XCTestCase {
    func testLabelsOfNonDropRates() {
        XCTAssertEqual(TimecodeRate.fps2997nd.label(of: 108_000), "1:00:00:00")
        XCTAssertEqual(TimecodeRate.fps2997nd.label(of: 0), "0:00:00:00")
        XCTAssertEqual(TimecodeRate.fps25.label(of: 25 * 3600 + 24), "1:00:00:24")
        XCTAssertEqual(TimecodeRate.fps24.label(of: 24 * 60 + 5), "0:01:00:05")
        XCTAssertEqual(TimecodeRate.fps30nd.label(of: TimecodeRate.fps30nd.maxFrame), "23:59:59:29")
    }

    func testDropFrameSkipsTheDroppedLabels() {
        let df = TimecodeRate.fps2997df
        XCTAssertEqual(df.label(of: 1799), "0:00:59;29")
        XCTAssertEqual(df.label(of: 1800), "0:01:00;02", "frames 0 and 1 of a minute are not counted")
        XCTAssertEqual(df.label(of: 17982), "0:10:00;00", "every tenth minute keeps them")
        XCTAssertEqual(df.index(of: "0:01:00;02"), 1800)
        XCTAssertEqual(df.index(of: "0:10:00;00"), 17982)
        XCTAssertNil(df.index(of: "0:01:00;00"), "a dropped label")
        XCTAssertNil(df.index(of: "0:01:00;01"))
        XCTAssertNotNil(df.index(of: "0:01:01;00"))
        XCTAssertEqual(df.index(of: "1:00:00:00"), 107_892, "':' is taken as ';'")
        XCTAssertEqual(df.maxFrame, 2_589_407)
        XCTAssertEqual(df.label(of: df.maxFrame), "23:59:59;29")
    }

    func testLabelAndIndexAreInverseOnEveryRate() {
        for rate in TimecodeRate.allCases {
            for index in [0, 1, 29, 30, 1799, 1800, 1801, 17981, 17982, 107_892, 108_000, rate.maxFrame] {
                let n = min(index, rate.maxFrame)
                XCTAssertEqual(rate.index(of: rate.label(of: n)), n, "\(rate) \(n)")
            }
        }
    }

    func testBadLabelsAreRejected() {
        let r = TimecodeRate.fps25
        for bad in [
            "", "1:00:00", "1:00:00:00:00", "a:00:00:00", "1:60:00:00", "1:00:60:00", "1:00:00:25", "-1:00:00:00",
            "24:00:00:00", "1::00:00", "1:00:00:0x", "99999:00:00:00",
        ] {
            XCTAssertNil(r.index(of: bad), bad)
        }
        XCTAssertEqual(r.index(of: " 1:00:00:24 "), 25 * 3600 + 24, "spaces around are fine")
        XCTAssertEqual(r.index(of: "23:59:59:24"), r.maxFrame)
    }

    func testDurationFollowsTheRealFrameRate() {
        let r = TimecodeRate.fps2997nd
        XCTAssertEqual(r.duration(start: 108_000, end: 216_000), 3603.6, accuracy: 0.0001)
        XCTAssertEqual(r.frames(forSeconds: 3603.6), 108_000)
        XCTAssertEqual(TimecodeRate.fps25.duration(start: 0, end: 250), 10, accuracy: 0.0001)
        XCTAssertEqual(TimecodeRate.fps30df.realFPS, 30, "30 drop-frame runs at 30 real frames a second")
    }

    func testSpecReadsAKind() throws {
        let kind = JSONValue.parse(
            #"{"type":"timecode","patch":"p","channel":2,"rate":"fps_25","start_frame":90000,"end_frame":null}"#)
        let spec = try XCTUnwrap(TimecodeSpec(kind: kind))
        XCTAssertEqual(spec.channel, 2)
        XCTAssertEqual(spec.startLabel, "1:00:00:00")
        XCTAssertNil(spec.duration, "no end: until stopped")
        XCTAssertEqual(spec.endLabel, "1:00:00:00", "no end: the End field shows the start")
        XCTAssertNil(TimecodeSpec(kind: JSONValue.parse(#"{"type":"timecode","rate":"fps_99"}"#)))
    }
}

/// A Timecode cue's patch problem points at its own tab.
final class TimecodeProblemTextTests: XCTestCase {
    func testPatchMissingOnATimecodeCueNamesTheSettingsTab() throws {
        let decoded = try ServerMessage.decode(
            #"{"type":"runtime","seq":1,"changes":[{"type":"problems","cue":"c","problems":[{"type":"patch_missing","patch":"p"}]}]}"#
        )
        guard case .runtime(_, let changes) = decoded, case .problems(_, let list) = changes.first else {
            return XCTFail("\(decoded)")
        }
        let timecode = try XCTUnwrap(
            CueStateStyle.brokenDetail(
                reason: nil, problems: list, groupWarning: false, label: \.raw, kind: "timecode"))
        XCTAssertEqual(timecode, loc("problem.patch_missing.timecode"))
        XCTAssertTrue(timecode.contains("Settings tab"), timecode)
        let audio = CueStateStyle.brokenDetail(
            reason: nil, problems: list, groupWarning: false, label: \.raw, kind: "audio")
        XCTAssertEqual(audio, loc("problem.patch_missing"), "an Audio cue still points at the I/O tab")
    }
}

/// The Timecode cue in the app (CT-33; QLab 5 manual pp. 378-379), each flow of #929 on the real engine: the
/// operator's action on the window, then what the list and the Settings tab show.
extension VideoCueTests {
    var timecodePanel: TimecodePanel { wc.inspector.timecodePanel }

    func timecodeKind(_ id: ModelID) -> JSONValue? { store.model?.cue(id)?.raw["kind"] }

    /// Adds a Timecode cue as the toolbar does and shows its Settings tab.
    func addTimecodeCue() async throws -> ModelID {
        let added = await wc.editor.add(.timecode)
        let id = try XCTUnwrap(added)
        await soon("the Timecode cue is selected") { self.wc.inspector.cue?.id == id }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timecode")
        wc.window?.layoutIfNeeded()
        return id
    }

    // MARK: Flow: Add a Timecode cue

    /// The toolbar button or Cues > Timecode adds a cue named after its start, 29.97 non-drop from 1:00:00:00 to
    /// 2:00:00:00 with the duration 01:00:03.60, three tabs, and no channel chosen so the row is broken.
    func testAddATimecodeCue() async throws {
        try await openNewWorkspace()
        // Beside Network, as in QLab 5's toolbar.
        let group = try XCTUnwrap(CueToolbarView.kinds.firstIndex { $0.contains(.timecode) }, "a Timecode button")
        let segment = try XCTUnwrap(CueToolbarView.kinds[group].firstIndex(of: .timecode))
        XCTAssertEqual(CueToolbarView.kinds[group], [.network, .midi, .timecode])
        let before = wc.cueList.roots.count
        wc.cueToolbar.add(group: group, segment: segment)
        await soon("a cue was added and selected") {
            self.wc.cueList.roots.count == before + 1 && self.wc.cueList.selectedIDs().count == 1
        }
        let id = try XCTUnwrap(wc.cueList.selectedIDs().first)
        await soon("the inspector shows it") { self.wc.inspector.cue?.id == id }
        XCTAssertEqual(store.model?.cue(id)?.kindType, "timecode")
        let type = try XCTUnwrap(cueCell(id, "status")).images[4]
        XCTAssertEqual(Icon.drawing(shownBy: type.image), .kindTimecode)
        XCTAssertEqual(type.accessibilityLabel(), loc("cue.type.timecode"))
        XCTAssertEqual(cell(id, "name"), "1:00:00:00")
        XCTAssertEqual(cell(id, "duration"), "1:00:03.60")
        let tabs = wc.inspector.tabView.tabViewItems.compactMap { $0.identifier as? String }
        XCTAssertEqual(tabs, ["basics", "triggers", "timecode"])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timecode")
        let p = timecodePanel
        XCTAssertEqual(p.ltcRadio.state, .on)
        XCTAssertFalse(p.mtcRadio.isEnabled, "openLab has no MIDI")
        XCTAssertEqual(p.channelField.stringValue, "0")
        XCTAssertEqual(p.ratePopup.titleOfSelectedItem, loc("inspector.timecode.rate.fps_29_97_nd"))
        XCTAssertEqual(p.startField.stringValue, "1:00:00:00")
        XCTAssertEqual(p.endField.stringValue, "2:00:00:00")
        XCTAssertNotNil(p.patchPopup.titleOfSelectedItem, "the workspace's first audio patch")
        XCTAssertNotNil(brokenTip(id), "no channel chosen")

        let delegate = AppDelegate()
        delegate.appController = app
        let items = MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items)
        let entry = try XCTUnwrap(items.first { $0.representedObject as? String == "timecode" })
        delegate.newCue(entry)
        await soon("the menu added a second cue") { self.wc.cueList.roots.count == before + 2 }
    }

    // MARK: Flow: Choose the output channel

    /// Typing channel 1 makes the cue playable (no longer broken); 0 or a non-number is refused and shows what the
    /// cue holds.
    func testChoosingAnOutputChannelMakesTheCuePlayable() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        XCTAssertNotNil(brokenTip(id))
        try typeInto(timecodePanel.channelField, "1")
        await soon("channel 1 is in the model") { self.timecodeKind(id)?["channel"]?.doubleValue == 1 }
        await soon("no longer broken") { self.brokenTip(id) == nil }
        try typeInto(timecodePanel.channelField, "two")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.timecode.channelRefused"))
        XCTAssertEqual(timecodePanel.channelField.stringValue, "1")
        XCTAssertEqual(timecodeKind(id)?["channel"]?.doubleValue, 1)
    }

    // MARK: Flow: Edit the times and the duration

    /// Typing an end time moves the Duration; typing a Duration moves the end time; a bad label or an end before the
    /// start is refused and nothing changes.
    func testEditingTheEndTimeAndTheDuration() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        try typeInto(timecodePanel.endField, "1:30:00:00")
        await soon("end moved") { self.timecodeKind(id)?["end_frame"]?.doubleValue == 162_000 }
        await soon("duration follows") { self.cell(id, "duration") == "30:01.80" }
        // Duration 10 minutes -> end = start + round(600 * 29.97) frames.
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        try typeInto(wc.inspector.durationField, "10:00.00")
        await soon("the end follows the duration") { self.timecodeKind(id)?["end_frame"]?.doubleValue == 125_982 }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timecode")
        await soon("the end field shows it") { self.timecodePanel.endField.stringValue == "1:09:59:12" }
        // The list's own Duration cell edits it too.
        XCTAssertTrue(wc.cueList.beginCellEdit(id, column: "duration"), "a Timecode cue's duration is typed")
        try typeInto(wc.cueList.cellEditor, "5:00.00")
        await soon("the list's Duration cell moved the end") {
            self.timecodeKind(id)?["end_frame"]?.doubleValue == 116_991
        }
        // Refusals.
        try typeInto(timecodePanel.startField, "1:00:00:45")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.timecode.timeRefused"))
        XCTAssertEqual(timecodePanel.startField.stringValue, "1:00:00:00")
        try typeInto(timecodePanel.endField, "0:30:00:00")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.timecode.endBeforeStart"))
        XCTAssertEqual(timecodeKind(id)?["end_frame"]?.doubleValue, 116_991)
        // An empty end runs until stopped; the End field then shows the start (QLab 5 manual p. 379) and the list
        // and Basics both read a zero duration.
        try typeInto(timecodePanel.endField, "")
        await soon("no end") { self.timecodeKind(id)?["end_frame"] == .null }
        await soon("the End field shows the start") { self.timecodePanel.endField.stringValue == "1:00:00:00" }
        XCTAssertEqual(cell(id, "duration"), CueTime.running(0))
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        XCTAssertEqual(wc.inspector.durationField.stringValue, CueTime.precise(0))
        // Typing the start label as the end is the same: until stopped.
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timecode")
        try typeInto(timecodePanel.endField, "1:30:00:00")
        await soon("an end again") { self.timecodeKind(id)?["end_frame"]?.doubleValue == 162_000 }
        try typeInto(timecodePanel.endField, "1:00:00:00")
        await soon("end equal to start: until stopped") { self.timecodeKind(id)?["end_frame"] == .null }
    }

    // MARK: Fields commit as they are left

    /// Tab or a click elsewhere takes what was typed, as Return does; Escape gives the field back what the cue holds.
    func testLeavingAFieldTakesWhatWasTyped() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        let window = try XCTUnwrap(wc.window)
        func type(_ field: NSTextField, _ text: String) throws {
            XCTAssertTrue(window.makeFirstResponder(field))
            let editor = try XCTUnwrap(window.firstResponder as? NSTextView)
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
        }
        try type(timecodePanel.channelField, "3")
        let tab = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\t", charactersIgnoringModifiers: "\t", isARepeat: false, keyCode: 48))
        window.sendEvent(tab)
        await soon("Tab took the channel") { self.timecodeKind(id)?["channel"]?.doubleValue == 3 }
        try type(timecodePanel.startField, "1:00:10:00")
        XCTAssertTrue(window.makeFirstResponder(nil), "a click elsewhere")
        await soon("click-away took the start") { self.timecodeKind(id)?["start_frame"]?.doubleValue == 108_300 }
        try type(timecodePanel.endField, "1:30:00:00")
        _ = timecodePanel.control(
            timecodePanel.endField, textView: try XCTUnwrap(window.firstResponder as? NSTextView),
            doCommand: #selector(NSResponder.cancelOperation(_:)))
        XCTAssertEqual(timecodePanel.endField.stringValue, "2:00:00:00", "Escape gives back the stored end")
        XCTAssertEqual(timecodeKind(id)?["end_frame"]?.doubleValue, 216_000, "and nothing was sent")
    }

    /// Choosing another tab while a field still holds typed text takes the text, and the tab bar marks the tab the
    /// panel shows when Settings is chosen again (the commit's refresh must not leave a stale tab marked).
    func testChoosingATabWithTypedTextTakesItAndTheBarFollows() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        let window = try XCTUnwrap(wc.window)
        let inspector = wc.inspector
        func chosenInBar() -> String? { inspector.tabBar.buttons.first { $0.isChosen }?.tabID }
        func assertAgree(_ tab: String, _ note: String) {
            XCTAssertEqual(inspector.tabView.selectedTabViewItem?.identifier as? String, tab, note)
            XCTAssertEqual(chosenInBar(), tab, "the bar marks the tab shown: \(note)")
        }
        let cases: [(NSTextField, String, String, String, Double)] = [
            (timecodePanel.endField, "1:00:06:00", "end", "end_frame", 108_180),
            (timecodePanel.startField, "1:00:01:00", "start", "start_frame", 108_030),
            (timecodePanel.channelField, "2", "channel", "channel", 2),
        ]
        for (field, text, name, key, value) in cases {
            XCTAssertTrue(window.makeFirstResponder(field))
            let editor = try XCTUnwrap(window.firstResponder as? NSTextView)
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
            // The tab bar's own button path.
            inspector.tabBar.onChoose?("basics")
            assertAgree("basics", "\(name) typed, Basics chosen")
            await soon("the \(name) was taken") { self.timecodeKind(id)?[key]?.doubleValue == value }
            inspector.tabBar.onChoose?("timecode")
            assertAgree("timecode", "\(name): back to Settings")
            XCTAssertNil(field.currentEditor(), "\(name) is not left being edited")
        }
    }

    // MARK: Fields follow the model

    /// A time typed and committed is shown in the new rate's format after a rate change, even with the caret still
    /// in the field (Return leaves it there); the Settings tab's refusal does not follow to the Basics tab; the
    /// Channel field carries no note and the unnamed cue's start is the Basics name's hint, not its text.
    func testFieldsFollowTheModelAndTheSettingsTabIsPlain() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        try typeInto(timecodePanel.endField, "1:30:00:00")
        await soon("end moved") { self.timecodeKind(id)?["end_frame"]?.doubleValue == 162_000 }
        choose(loc("inspector.timecode.rate.fps_29_97_df"), in: timecodePanel.ratePopup)
        await soon("the End field is in the drop-frame form") {
            let text = self.timecodePanel.endField.stringValue
            return text == "1:30:00;00"
        }
        try typeInto(timecodePanel.startField, "1:00:00:99")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.timecode.timeRefused"))
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, "", "the refusal belongs to the Settings tab")
        XCTAssertEqual(wc.inspector.nameField.stringValue, "", "nothing is typed as the name")
        XCTAssertEqual(wc.inspector.nameField.placeholderString, timecodePanel.spec?.startLabel)
        XCTAssertEqual(cell(id, "name"), timecodePanel.spec?.startLabel, "the list still names it")
        var labels: [String] = []
        func collect(_ v: NSView) {
            for sub in v.subviews {
                if let t = sub as? NSTextField, !t.isEditable { labels.append(t.stringValue) }
                collect(sub)
            }
        }
        collect(timecodePanel.view)
        XCTAssertFalse(labels.contains { $0.contains("sends nothing") }, "no note beside Channel")
    }

    // MARK: Flow: Change the frame rate

    /// A different frame rate keeps the labels (1:00:00:00 stays 1:00:00:00); a drop-frame rate writes them with ';'.
    func testChangingTheFrameRateKeepsTheLabels() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        choose(loc("inspector.timecode.rate.fps_25"), in: timecodePanel.ratePopup)
        await soon("25 fps") { self.timecodeKind(id)?["rate"]?.stringValue == "fps_25" }
        await soon("the labels stay") { self.timecodePanel.startField.stringValue == "1:00:00:00" }
        XCTAssertEqual(timecodePanel.endField.stringValue, "2:00:00:00")
        XCTAssertEqual(timecodeKind(id)?["start_frame"]?.doubleValue, 90_000, "the frame behind the label follows")
        XCTAssertEqual(cell(id, "duration"), "1:00:00.00", "an hour of 25 fps")
        choose(loc("inspector.timecode.rate.fps_29_97_df"), in: timecodePanel.ratePopup)
        await soon("drop frame") { self.timecodeKind(id)?["rate"]?.stringValue == "fps_29_97_df" }
        await soon("drop-frame labels") { self.timecodePanel.startField.stringValue == "1:00:00;00" }
    }

    // MARK: Flow: Save and reopen

    /// The settings are saved with the show and read back, and Show Mode locks the controls.
    func testTimecodeSettingsSurviveSaveAndReopen() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        try typeInto(timecodePanel.channelField, "2")
        choose(loc("inspector.timecode.rate.fps_24"), in: timecodePanel.ratePopup)
        await soon("24 fps") { self.timecodeKind(id)?["rate"]?.stringValue == "fps_24" }
        try typeInto(timecodePanel.startField, "0:10:00:00")
        await soon("start moved") { self.timecodeKind(id)?["start_frame"]?.doubleValue == 14_400 }
        try typeInto(timecodePanel.endField, "0:20:00:00")
        await soon("every edit is in the model") {
            let k = self.timecodeKind(id)
            return k?["channel"]?.doubleValue == 2 && k?["rate"]?.stringValue == "fps_24"
                && k?["start_frame"]?.doubleValue == 14_400 && k?["end_frame"]?.doubleValue == 28_800
        }
        let settled = timecodeKind(id)
        let path = engine.folder.appendingPathComponent("timecode-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        await assertEventually("the window shows the workspace") {
            self.app.windows[self.doc]?.store.model != nil && self.app.windows[self.doc]?.cueList.listID != nil
        }
        XCTAssertEqual(timecodeKind(id), settled)
        wc.cueList.selectAsUser([id])
        await soon("shown") { self.wc.inspector.cue?.id == id }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timecode")
        XCTAssertEqual(timecodePanel.startField.stringValue, "0:10:00:00")
        XCTAssertEqual(timecodePanel.channelField.stringValue, "2")
        wc.setShowMode(true)
        XCTAssertFalse(timecodePanel.channelField.isEnabled)
        XCTAssertFalse(timecodePanel.ratePopup.isEnabled)
    }
}
