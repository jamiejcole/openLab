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

    /// Return gives the keys back from the Timecode tab's boxes; Esc drops what was typed.
    func testReturnAndEscInTheTimecodeBoxesGiveTheKeysBack() async throws {
        try await openNewWorkspace()
        let id = try await addTimecodeCue()
        for (field, text) in [
            (timecodePanel.channelField, "1"), (timecodePanel.startField, "1:00:10:00"),
            (timecodePanel.endField, "1:30:00:00"),
        ] {
            try typeInto(field, text)
            XCTAssertFalse(wc.window?.firstResponder is NSText, "Return from \(text)")
        }
        await soon("taken") { self.timecodeKind(id)?["end_frame"]?.doubleValue == 162_000 }
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(timecodePanel.startField))
        let editor = try XCTUnwrap(window.firstResponder as? NSTextView)
        editor.selectAll(nil)
        editor.insertText("2", replacementRange: editor.selectedRange())
        editor.doCommand(by: #selector(NSResponder.cancelOperation(_:)))
        XCTAssertFalse(window.firstResponder is NSText, "Esc")
        XCTAssertEqual(timecodePanel.startField.stringValue, "1:00:10:00")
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
            doCommandBy: #selector(NSResponder.cancelOperation(_:)))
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

/// The logic under timecode input: a trigger time as typed and shown, captured from a frame, and a list's settings
/// read and written as the engine has them.
final class TimecodeInputSpecTests: XCTestCase {
    /// What the field shows after `text` is typed, or nil when it is refused.
    private func shown(
        _ text: String, realTime: Bool, format: TimecodeSyncSettings.Format, as shown: TimecodeSyncSettings.Format
    ) -> String? {
        guard let p = TimecodeTriggerSpec.parse(text, realTime: realTime, format: format) else { return nil }
        var spec = TimecodeTriggerSpec()
        spec.realTime = realTime
        (spec.hours, spec.minutes, spec.seconds, spec.fraction) = (p.hours, p.minutes, p.seconds, p.fraction)
        return spec.display(shown)
    }

    func testATriggerTimeIsReadFromTheRightAndRefusedOutOfRange() {
        let f = TimecodeSyncSettings.Format.fps30nd
        XCTAssertEqual(shown("1000500", realTime: false, format: f, as: f), "1:00:05:00")
        XCTAssertEqual(shown("5", realTime: false, format: f, as: f), "0:00:00:05")
        XCTAssertEqual(shown("1:2:3:4", realTime: false, format: f, as: f), "1:02:03:04")
        for bad in ["1:00:00:30", "24:00:00:00", "0:60:00:00", "x", "", "1:00:00:00:00", "-1"] {
            XCTAssertNil(TimecodeTriggerSpec.parse(bad, realTime: false, format: f), bad)
        }
        XCTAssertNil(TimecodeTriggerSpec.parse("0:00:00:25", realTime: false, format: .fps25), "frames below 25")
        XCTAssertEqual(shown("1:00:05.50", realTime: true, format: f, as: f), "1:00:05.50")
        // Real time reads a decimal point as the other time fields do; digits alone still fill from the right.
        XCTAssertEqual(shown("1:00:00.5", realTime: true, format: f, as: f), "1:00:00.50")
        XCTAssertEqual(shown("1:00:00.05", realTime: true, format: f, as: f), "1:00:00.05")
        XCTAssertEqual(shown("10.25", realTime: true, format: f, as: f), "0:00:10.25")
        XCTAssertEqual(shown(".5", realTime: true, format: f, as: f), "0:00:00.50")
        XCTAssertEqual(shown("59.999", realTime: true, format: f, as: f), "0:01:00.00", "rounded to a hundredth")
        XCTAssertEqual(shown("1000050", realTime: true, format: f, as: f), "1:00:00.50")
        for bad in ["23:59:59.999", "1:60:00.5", "1:00:00.", "1:00:00.5x", "1:00:00:00.5", "1:00:00.-5"] {
            XCTAssertNil(TimecodeTriggerSpec.parse(bad, realTime: true, format: f), bad)
        }
        XCTAssertEqual(
            shown("1:00:00.05", realTime: false, format: f, as: f), "1:00:00:05", "frames: a point separates")
        XCTAssertEqual(
            shown("1:00:00:00", realTime: false, format: .fps30df, as: .fps30df), "1:00:00;00",
            "drop frame shows a semicolon")
    }

    func testCapturingAFrameKeepsTheMomentInEitherForm() {
        var spec = TimecodeTriggerSpec()
        XCTAssertFalse(spec.enabled)
        XCTAssertEqual(spec.display(.fps30nd), "0:00:00:00", "a new cue starts at zero")
        spec.take(frame: 108_015, format: .fps30nd)
        XCTAssertEqual(spec.display(.fps30nd), "1:00:00:15")
        XCTAssertEqual(spec.frame(.fps30nd), 108_015)
        spec.realTime = true
        spec.take(frame: 108_015, format: .fps30nd)
        XCTAssertEqual(spec.display(.fps30nd), "1:00:00.50")
        XCTAssertEqual(spec.frame(.fps30nd), 108_015, "real time reads back as the same frame")
    }

    func testAListsSettingsRoundTripAndDefaultAsTheEngine() throws {
        let none = TimecodeSyncSettings(json: nil)
        XCTAssertEqual(none, TimecodeSyncSettings())
        XCTAssertFalse(none.sync)
        XCTAssertEqual(none.onStart, .allEarlier, "a new list starts every earlier cue")
        XCTAssertEqual(none.freewheel, 0.25)
        let json = try XCTUnwrap(
            JSONValue.parse(
                #"{"sync":true,"kind":"ltc","format":"fps_25","input_patch":"00000000-0000-0000-0000-000000000002","channel":3,"midi_device":null,"on_start":"lookback","lookback":10.0,"on_stop":"stop","freewheel":1.5}"#
            ))
        let read = TimecodeSyncSettings(json: json)
        XCTAssertTrue(read.follows)
        XCTAssertEqual(read.channel, 3)
        XCTAssertEqual(TimecodeSyncSettings(json: read.json), read, "it writes what it read")
        XCTAssertEqual(read.json["lookback"]?.doubleValue, 10)
        XCTAssertNil(TimecodeSyncSettings.seconds("3", max: 2), "past the limit")
        XCTAssertEqual(TimecodeSyncSettings.seconds(" 1.5 ", max: 2), 1.5)
    }
}

/// Timecode input in the app (TRG-04; QLab 5 manual pp. 164-167), each flow of the issue on the real engine with
/// its virtual MIDI and audio inputs: the operator's action on the window, then what the window shows.
extension MidiTests {
    var listPane: CueListTimecodePane { wc.inspector.cueListView.timecodePane }
    var timecodeRow: TimecodeTriggerRow { wc.inspector.timecodeTrigger }
    var shownList: ModelID { wc.cueList.listID ?? "none" }

    func listTimecode(_ list: ModelID? = nil) -> TimecodeSyncSettings {
        store.model?.cueLists.first { $0.id == (list ?? shownList) }?.timecodeSettings ?? TimecodeSyncSettings()
    }

    func timecodeTrigger(_ id: ModelID) -> TimecodeTriggerSpec {
        TimecodeTriggerSpec(json: store.model?.cue(id)?.raw["triggers"]?["timecode"])
    }

    /// The window's list on its Timecode tab in the inspector.
    func showTimecodeTab() async {
        let list = shownList
        wc.inspector.showCueList(list)
        wc.inspector.cueListView.choose(CueListInspectorView.timecode)
        await soon("the list's Timecode tab") {
            self.wc.inspector.shownCueList == list && !self.listPane.isHiddenOrHasHiddenAncestor
        }
        wc.window?.layoutIfNeeded()
    }

    /// The window's list follows MTC from the MIDI input `device`, set on its Timecode tab.
    func syncToMtc(_ device: String) async {
        await plug(device, output: false)
        await showTimecodeTab()
        listPane.syncCheck.performClick(nil)
        await soon("the list is synced") { self.listTimecode().sync }
        choose(listPane.sourcePopup, device)
        await soon("the list follows \(device)") { self.listTimecode().midiDevice == device }
    }

    /// A Wait cue whose timecode trigger is `label`, set on its Triggers tab.
    func timecodeCue(at label: String, line: UInt = #line) async throws -> ModelID {
        let id = try await add(.wait)
        await show(id, tab: "triggers")
        timecodeRow.check.performClick(nil)
        await soon("the trigger is on", line: line) { self.timecodeTrigger(id).enabled }
        try type(label, in: timecodeRow.field)
        await soon("the trigger is \(label)", line: line) {
            self.timecodeTrigger(id).display(self.listTimecode().format) == label
        }
        return id
    }

    /// MTC arrives from `device`, starting at `from`.
    func mtc(_ device: String, from: String, seconds: Double, rate: TimecodeRate = .fps30nd, full: Bool = true)
        async throws
    {
        let played = try await engine.playMtc(from: from, rate: rate, seconds: seconds, device: device, full: full)
        XCTAssertTrue(played, "the engine took the MTC")
        await sync()
    }

    var paused: (ModelID) -> Bool { { self.store.cueStates[$0]?.state == .paused } }

    /// The drawn rows of the Timecode Status window's incoming section: each row's two lines and code.
    func incomingCells() -> [[String]] {
        let t = app.timecodeStatus.incomingTable
        return (0..<t.numberOfRows).map { r in
            (1..<t.numberOfColumns).flatMap { c -> [String] in
                guard let cell = t.view(atColumn: c, row: r, makeIfNecessary: true) as? TwoLineCell else { return [] }
                return [cell.firstLine, cell.second.stringValue]
            }
        }
    }

    func outgoingCells() -> [[String]] {
        let t = app.timecodeStatus.outgoingTable
        return (0..<t.numberOfRows).map { r in
            (1..<t.numberOfColumns).flatMap { c -> [String] in
                guard let cell = t.view(atColumn: c, row: r, makeIfNecessary: true) as? TwoLineCell else { return [] }
                return [cell.firstLine, cell.second.stringValue]
            }
        }
    }

    /// Set a timecode trigger on a cue: off at zero on a new cue, typed from the right, refused out of range with
    /// the old time kept and the reason shown, switched to real time keeping the moment, kept over save and reopen.
    func testSetATimecodeTriggerOnACue() async throws {
        try await newWorkspace()
        let id = try await add(.wait)
        await show(id, tab: "triggers")
        XCTAssertEqual(timecodeRow.check.state, .off, "a new cue's box is off")
        XCTAssertEqual(timecodeRow.field.stringValue, "0:00:00:00")
        timecodeRow.check.performClick(nil)
        await soon("on") { self.timecodeTrigger(id).enabled }
        try type("1000500", in: timecodeRow.field)
        await soon("typed from the right") { self.timecodeRow.field.stringValue == "1:00:05:00" }
        try type("1:00:00:45", in: timecodeRow.field)
        XCTAssertEqual(timecodeRow.field.stringValue, "1:00:05:00", "the old time is shown again")
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("timecodeTrigger.refused"))
        XCTAssertEqual(timecodeTrigger(id).display(.fps30nd), "1:00:05:00")
        // Switched with the time field still focused: it shows the new form at once, not on leaving it.
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(timecodeRow.field))
        choose(timecodeRow.formatPopup, loc("timecodeTrigger.format.realTime"))
        await soon("real time") { self.timecodeTrigger(id).realTime }
        await soon("the focused field in real time") { self.timecodeRow.field.stringValue == "1:00:05.00" }
        XCTAssertNotNil(timecodeRow.field.currentEditor(), "still focused")
        wc.window?.makeFirstResponder(nil)
        XCTAssertEqual(timecodeRow.field.stringValue, "1:00:05.00", "the same moment in real time")
        // A decimal point is the seconds', as in the other time fields: half a second, not five hundredths.
        try type("1:00:00.5", in: timecodeRow.field)
        await soon("half a second past") { self.timecodeTrigger(id).fraction == 50 }
        XCTAssertEqual(timecodeRow.field.stringValue, "1:00:00.50")
        try type("1:00:05.00", in: timecodeRow.field)
        await soon("back to 1:00:05") {
            self.timecodeTrigger(id).seconds == 5 && self.timecodeTrigger(id).fraction == 0
        }
        let path = engine.folder.appendingPathComponent("tc-trigger-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        await soon("reopened") { self.app.windows[self.doc]?.store.model?.cue(id) != nil }
        await show(id, tab: "triggers")
        XCTAssertEqual(timecodeRow.check.state, .on)
        XCTAssertEqual(timecodeRow.field.stringValue, "1:00:05.00")
        XCTAssertEqual(timecodeRow.formatPopup.titleOfSelectedItem, loc("timecodeTrigger.format.realTime"))
        // A pasted copy: its own trigger off at the start of the day, the original's kept.
        let copied = await wc.editor.copySelection(of: [id])
        XCTAssertTrue(copied)
        await wc.editor.paste(after: [id])
        await soon("a pasted copy") { self.store.model?.cueLists.first?.cues.count == 2 }
        let copy = try XCTUnwrap(store.model?.cueLists.first?.cues.last?.id)
        XCTAssertNotEqual(copy, id)
        XCTAssertEqual(timecodeTrigger(copy), TimecodeTriggerSpec(json: nil))
        XCTAssertTrue(timecodeTrigger(id).enabled)
        await show(copy, tab: "triggers")
        XCTAssertEqual(timecodeRow.check.state, .off)
        XCTAssertEqual(timecodeRow.field.stringValue, "0:00:00:00")
    }

    /// Turn on sync for a cue list: the Timecode tab starts off and not in sync; MTC offers MIDI inputs only, LTC
    /// the input patches; no source reads as not following; every setting reaches the workspace.
    func testTurnOnSyncForACueList() async throws {
        guard case .success = await engine.request(.inputPlug(name: "Desk In", channels: 2)) else {
            return XCTFail("input")
        }
        try await newWorkspace()
        await plug("Out Only", output: true)
        await plug("TC In", output: false)
        await showTimecodeTab()
        XCTAssertEqual(listPane.syncCheck.state, .off)
        XCTAssertEqual(listPane.stateLabel.stringValue, loc("timecode.state.notSynced"))
        listPane.syncCheck.performClick(nil)
        await soon("synced") { self.listTimecode().sync }
        XCTAssertEqual(listPane.stateLabel.stringValue, loc("timecode.state.noSource"), "no source: not following")
        XCTAssertTrue(listPane.sourcePopup.itemTitles.contains("TC In"))
        XCTAssertFalse(listPane.sourcePopup.itemTitles.contains("Out Only"), "an output is not a source")
        choose(listPane.sourcePopup, "TC In")
        await soon("follows TC In") { self.listTimecode().follows }
        XCTAssertEqual(listPane.stateLabel.stringValue, loc("timecode.state.notSynced"), "until code arrives")
        for format in TimecodeSyncSettings.Format.allCases {
            choose(listPane.formatPopup, loc("timecode.format.\(format.rawValue)"))
            await soon("\(format)") { self.listTimecode().format == format }
        }
        choose(listPane.formatPopup, loc("timecode.format.fps_25"))
        choose(listPane.onStopPopup, loc("timecode.onStop.stop"))
        try type("1.5", in: listPane.freewheelField)
        choose(listPane.kindPopup, loc("timecode.kind.ltc"))
        await soon("LTC") { self.listTimecode().kind == .ltc && self.listPane.sourcePopup.numberOfItems > 1 }
        XCTAssertFalse(listPane.sourcePopup.itemTitles.contains("TC In"), "a MIDI input is not an LTC source")
        let patch = try XCTUnwrap(store.model?.inputPatches.first)
        let patchTitle = try XCTUnwrap(listPane.sourcePopup.itemTitles.first { $0.contains("Desk In") })
        choose(listPane.sourcePopup, patchTitle)
        XCTAssertFalse(listPane.channelPopup.isHidden, "LTC reads one channel")
        await soon("as many channels as the device has") { self.listPane.channelPopup.numberOfItems == 2 }
        choose(listPane.channelPopup, String(format: loc("timecode.channelN"), 2))
        await soon("every setting is in the workspace") {
            let s = self.listTimecode()
            return s.inputPatch == patch.id && s.channel == 2 && s.format == .fps25 && s.onStop == .stop
                && s.freewheel == 1.5 && s.midiDevice == "TC In"
        }
        wc.window?.layoutIfNeeded()
        XCTAssertEqual(listPane.channelPopup.frame.width, 104, "as wide for two inputs as for 64")
        try type("3", in: listPane.freewheelField)
        XCTAssertEqual(listPane.freewheelField.stringValue, "1.5", "past 2 s is refused")
        XCTAssertFalse(wc.inspector.messageLabel.stringValue.isEmpty, "and says why")
        choose(listPane.onStopPopup, loc("timecode.onStop.pause"))
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, "", "the next change ends the refusal's message")
        await soon("pause") { self.listTimecode().onStop == .pause }
        choose(listPane.sourcePopup, loc("inspector.io.patchNone"))
        await soon("none chosen") { self.listTimecode().inputPatch == nil && !self.listTimecode().follows }

        // Two changes before the engine answers the first, with the tab drawn again between them (as it is up to
        // ten times a second while the list follows): both are kept.
        choose(listPane.onStartPopup, loc("timecode.onStart.do_not_start"))
        _ = wc.inspector.renderCueList()
        choose(listPane.onStopPopup, loc("timecode.onStop.nothing"))
        await soon("both changes kept") {
            self.listTimecode().onStart == .doNotStart && self.listTimecode().onStop == .nothing
        }
        try await play(0.3)
        XCTAssertEqual(listTimecode().onStart, .doNotStart, "the second did not send the first's field back")
        XCTAssertEqual(listPane.onStartPopup.titleOfSelectedItem, loc("timecode.onStart.do_not_start"))

        // Saved and opened again: every setting is back.
        choose(listPane.sourcePopup, patchTitle)
        await soon("the source again") { self.listTimecode().inputPatch == patch.id }
        let settings = listTimecode()
        let path = engine.folder.appendingPathComponent("tc-sync-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        await soon("reopened") { self.app.windows[self.doc]?.cueList.listID != nil }
        await showTimecodeTab()
        XCTAssertEqual(listTimecode(), settings)
        XCTAssertEqual(listPane.syncCheck.state, .on)
        XCTAssertEqual(listPane.formatPopup.titleOfSelectedItem, loc("timecode.format.fps_25"))
    }

    /// Play MTC in and see the cues fire: cue 1 starts on its frame and plays in the list, the tab reads in sync
    /// with the code; a full frame seeks to cue 2; 25 fps code into a 30 fps list warns on the tab and in the
    /// status window and keeps following.
    func testPlayMtcInAndSeeTheCuesFire() async throws {
        try await newWorkspace()
        let one = try await timecodeCue(at: "1:00:00:00")
        let two = try await timecodeCue(at: "1:00:10:00")
        let three = try await timecodeCue(at: "1:00:20:00")
        await syncToMtc("TC In")
        try await mtc("TC In", from: "0:59:58:00", seconds: 1.5)
        XCTAssertFalse(running(one), "not before its frame")
        try await mtc("TC In", from: "0:59:59:15", seconds: 1, full: false)
        await soon("cue 1 starts") { self.running(one) }
        XCTAssertEqual(status(one), loc("cue.state.running"), "drawn playing in the list")
        XCTAssertFalse(running(two) || running(three))
        await soon("in sync, the code shown") {
            self.listPane.stateLabel.stringValue.hasPrefix(loc("timecode.state.running"))
        }
        XCTAssertTrue(listPane.stateLabel.stringValue.contains("1:00:00"), listPane.stateLabel.stringValue)
        XCTAssertTrue(listPane.mismatchLabel.isHiddenOrHasHiddenAncestor)
        try await mtc("TC In", from: "1:00:09:20", seconds: 0.8)
        await soon("a full frame seeks: cue 2 starts") { self.running(two) }
        XCTAssertFalse(running(three))
        app.showTimecodeStatus()
        addTeardownBlock { @MainActor in self.app?.timecodeStatus.window?.close() }
        try await mtc("TC In", from: "1:00:12:00", seconds: 0.6, rate: .fps25)
        await soon("the tab warns of the format") { !self.listPane.mismatchLabel.isHiddenOrHasHiddenAncestor }
        XCTAssertTrue(listPane.mismatchLabel.stringValue.contains(loc("timecode.format.fps_25")))
        await soon("the status window warns too") {
            self.incomingCells().first?.contains { $0.contains(loc("timecode.format.fps_25")) } == true
        }
        XCTAssertTrue(running(two), "the list keeps following")
    }

    /// Timecode stops: the list freewheels (the tab counts down, the status window draws a disc), then pauses the
    /// cue it started and reads not in sync; code back at the same time resumes it.
    func testTimecodeStopsFreewheelAndOnStop() async throws {
        try await newWorkspace()
        let one = try await timecodeCue(at: "1:00:00:00")
        await syncToMtc("TC In")
        app.showTimecodeStatus()
        addTeardownBlock { @MainActor in self.app?.timecodeStatus.window?.close() }
        try await mtc("TC In", from: "0:59:59:20", seconds: 1)
        await soon("cue 1 runs") { self.running(one) }
        try await engine.advance(seconds: 0.1)
        await soon("freewheeling") {
            self.listPane.stateLabel.stringValue.hasPrefix(String(loc("timecode.state.freewheel").prefix(6)))
        }
        await soon("the status window draws the freewheel disc") {
            self.app.timecodeStatus.incoming.first?.state == .freewheel
        }
        let mark = app.timecodeStatus.incomingTable.view(atColumn: 0, row: 0, makeIfNecessary: true)
        XCTAssertEqual((mark as? TimecodeStateMark)?.kind, "freewheel-pause", "a yellow disc: the cues will pause")
        try await play(0.5)
        await soon("on stop: paused") { self.paused(one) }
        XCTAssertEqual(status(one), loc("cue.state.paused"))
        await soon("waiting") { self.listPane.stateLabel.stringValue == loc("timecode.state.notSynced") }
        try await mtc("TC In", from: "1:00:00:20", seconds: 0.5)
        await soon("code back: it runs again") { self.running(one) }
    }

    /// Capture a trigger from incoming timecode: with no code nothing changes and the inspector says why; with code
    /// arriving the field takes it, rounded to a frame, and the trigger is on.
    func testCaptureATriggerFromIncomingTimecode() async throws {
        try await newWorkspace()
        let id = try await add(.wait)
        await show(id, tab: "triggers")
        timecodeRow.captureButton.performClick(nil)
        XCTAssertEqual(
            wc.inspector.messageLabel.stringValue,
            String(format: loc("timecodeTrigger.notSynced"), store.model?.cueLists.first?.name ?? ""))
        XCTAssertFalse(timecodeTrigger(id).enabled, "nothing changes")
        await syncToMtc("TC In")
        wc.inspector.leaveCueList()  // as a press in the cue list does
        await show(id, tab: "triggers")
        timecodeRow.captureButton.performClick(nil)
        XCTAssertEqual(
            wc.inspector.messageLabel.stringValue,
            String(format: loc("timecodeTrigger.noCode"), store.model?.cueLists.first?.name ?? ""))
        XCTAssertEqual(timecodeRow.field.stringValue, "0:00:00:00")
        try await mtc("TC In", from: "1:00:30:00", seconds: 1)
        await soon("running") { self.store.timecodeInputs[self.shownList]?.state == .running }
        let frame = try XCTUnwrap(store.timecodeInputs[shownList]?.frame)
        timecodeRow.captureButton.performClick(nil)
        await soon("captured") {
            self.timecodeTrigger(id).enabled && self.timecodeTrigger(id).frame(.fps30nd) == Int(frame)
        }
        await soon("the field shows it") {
            self.timecodeRow.field.stringValue == TimecodeRate.fps30nd.label(of: Int(frame))
        }
        XCTAssertEqual(timecodeRow.check.state, .on)
    }

    /// The Timecode Status window: empty with nothing synced; the synced list with its source and running code;
    /// a playing Timecode cue under outgoing; Show opens the monitor on the newest stream; Float keeps it on top;
    /// closing the workspace empties it.
    func testTimecodeStatusWindow() async throws {
        try await newWorkspace()
        // Window > Timecode Status, Shift-Cmd-E.
        let item = try XCTUnwrap(
            MainMenu.make().windows.items.first { $0.action == #selector(AppDelegate.showTimecodeStatus(_:)) })
        XCTAssertEqual(item.keyEquivalent, "E")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command])
        let delegate = AppDelegate()
        delegate.appController = app
        XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(item.action), to: delegate, from: item))
        addTeardownBlock { @MainActor in
            self.app?.timecodeStatus.monitor?.window.close()
            self.app?.timecodeStatus.window?.close()
        }
        XCTAssertTrue(app.timecodeStatus.isVisible)
        XCTAssertEqual(app.timecodeStatus.incomingTable.numberOfRows, 0, "nothing synced: empty")
        _ = try await timecodeCue(at: "1:00:00:00")
        await syncToMtc("TC In")
        try await mtc("TC In", from: "0:59:59:00", seconds: 1)
        await soon("the list is listed running") { self.app.timecodeStatus.incoming.first?.state == .running }
        let row = try XCTUnwrap(incomingCells().first)
        XCTAssertTrue(row[0].contains(store.model?.cueLists.first?.name ?? "?"), "\(row)")
        XCTAssertTrue(row[1].contains("MTC") && row[1].contains("TC In"), "\(row)")
        XCTAssertTrue(row[2].hasPrefix("0:59:59") || row[2].hasPrefix("1:00:00"), "\(row)")
        // Every column ends inside the window.
        for t in [app.timecodeStatus.incomingTable, app.timecodeStatus.outgoingTable] {
            let visible = try XCTUnwrap(t.enclosingScrollView).contentView.bounds.width
            XCTAssertLessThanOrEqual(t.rect(ofColumn: t.numberOfColumns - 1).maxX, visible + 0.5)
            // Its rows run under the header's whole width, not as inset bands.
            if #available(macOS 11.0, *) { XCTAssertEqual(t.style, .fullWidth) }
        }
        // A long list name gives way before its workspace.
        let list = try XCTUnwrap(store.model?.cueLists.first)
        let long = String(repeating: "Storm and finale of the second act ", count: 3)
        guard case .success = await store.send(command: .renameCueList(id: list.id, name: long)) else {
            return XCTFail("rename")
        }
        await soon("the long name is listed") { self.incomingCells().first?.first?.hasPrefix("Storm") == true }
        let nameCell = try XCTUnwrap(
            app.timecodeStatus.incomingTable.view(atColumn: 1, row: 0, makeIfNecessary: true) as? TwoLineCell)
        nameCell.layoutSubtreeIfNeeded()
        let tail = nameCell.firstTail.convert(nameCell.firstTail.bounds, to: nameCell)
        XCTAssertTrue(nameCell.firstTail.stringValue.hasPrefix(" – "), nameCell.firstTail.stringValue)
        XCTAssertGreaterThanOrEqual(
            tail.width, nameCell.firstTail.intrinsicContentSize.width - 0.5, "the workspace whole")
        XCTAssertLessThanOrEqual(tail.maxX, nameCell.bounds.maxX + 0.5, "inside its column")
        let sender = try await add(.timecode)
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timecode")
        try type("1", in: wc.inspector.timecodePanel.channelField)
        await soon("the Timecode cue can play") {
            self.store.model?.cue(sender)?.raw["kind"]?["channel"]?.doubleValue == 1
        }
        wc.cueList.selectAsUser([sender])
        await soon("standing by on it") { self.playhead == sender }
        try await go()
        await soon("the cue is listed as sending") { self.app.timecodeStatus.outgoing.count == 1 }
        let sent = try XCTUnwrap(outgoingCells().first)
        XCTAssertTrue(sent.contains { $0.hasPrefix("1:00:00") }, "the code sent from its start: \(sent)")
        app.timecodeStatus.showIncomingButton.performClick(nil)
        let monitor = try XCTUnwrap(app.timecodeStatus.monitor)
        XCTAssertTrue(monitor.window.isVisible, "Show opens the monitor")
        XCTAssertTrue(monitor.window.styleMask.contains(.resizable))
        app.timecodeStatus.floatCheck.performClick(nil)
        XCTAssertEqual(app.timecodeStatus.window?.level, .floating)
        app.timecodeStatus.floatCheck.performClick(nil)
        XCTAssertEqual(app.timecodeStatus.window?.level, .normal)
        _ = await app.session.close(doc: doc, discardChanges: true)
        await assertEventually("closing the workspace empties it") {
            self.app.timecodeStatus.incoming.isEmpty && self.app.timecodeStatus.outgoing.isEmpty
        }
    }

    /// Cue list inspector states: a missing MIDI input stays chosen, named as not connected, the tab and the Warnings
    /// list say why for the list's timecode-triggered cue; Show Mode locks the tab; the narrow window keeps every
    /// control inside the tab without overlap.
    func testCueListInspectorStates() async throws {
        try await newWorkspace()
        let cue = try await timecodeCue(at: "1:00:00:00")
        await syncToMtc("TC In")
        await unplug("TC In")
        await soon("named as not connected") {
            self.listPane.sourcePopup.titleOfSelectedItem == String(format: loc("inputs.device.notConnected"), "TC In")
        }
        XCTAssertEqual(listTimecode().midiDevice, "TC In", "not silently replaced")
        await soon("the tab says why") {
            self.listPane.stateLabel.stringValue == loc("timecode.problem.source_missing")
        }
        XCTAssertEqual(listPane.stateLabel.textColor, MarkColour.caution, "in the Warnings rows' colour")
        let warning = try XCTUnwrap(WarningRows.make(store: store).first { $0.cue == cue })
        XCTAssertTrue(warning.detail.contains(loc("timecode.problem.source_missing")), warning.detail)
        wc.setShowMode(true)
        await soon("locked") { !self.listPane.syncCheck.isEnabled }
        for c in [listPane.kindPopup, listPane.sourcePopup, listPane.formatPopup, listPane.onStopPopup] as [NSControl] {
            XCTAssertFalse(c.isEnabled)
        }
        XCTAssertTrue(listPane.statusButton.isEnabled, "the status window still opens")
        wc.setShowMode(false)
        wc.window?.setContentSize(NSSize(width: 800, height: 500))
        wc.window?.layoutIfNeeded()
        let controls: [NSView] = [
            listPane.syncCheck, listPane.kindPopup, listPane.sourcePopup, listPane.formatPopup, listPane.statusButton,
            listPane.onStartPopup, listPane.onStopPopup, listPane.freewheelField,
        ]
        let frames = controls.map { $0.convert($0.bounds, to: listPane) }
        for (c, f) in zip(controls, frames) where f.maxY <= listPane.bounds.maxY && f.minY >= 0 {
            XCTAssertLessThanOrEqual(f.maxX, listPane.bounds.maxX + 0.5, "\(c) fits across")
        }
        for i in frames.indices {
            for j in frames.indices where j > i {
                XCTAssertFalse(frames[i].insetBy(dx: 1, dy: 1).intersects(frames[j]), "\(controls[i]) / \(controls[j])")
            }
        }
    }

    /// Show Mode and the engine under stress: a running list keeps its cue playing through 1000 broken MIDI
    /// messages and truncated MTC; edits stay blocked; the app keeps reading the code.
    func testShowModeAndTheEngineUnderStress() async throws {
        try await newWorkspace()
        let one = try await timecodeCue(at: "1:00:00:00")
        await syncToMtc("TC In")
        wc.setShowMode(true)
        try await mtc("TC In", from: "0:59:59:20", seconds: 1)
        await soon("cue 1 runs") { self.running(one) }
        listPane.syncCheck.performClick(nil)
        XCTAssertTrue(listTimecode().sync, "Show Mode blocks the edit")
        var junk: [[UInt8]] = [
            [0xF0, 0x7F, 0x7F, 0x01], [0xF1], [0xF0, 0x7F, 0x7F, 0x01, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xF7],
        ]
        for i in 0..<997 { junk.append([0xF1, UInt8(truncatingIfNeeded: i * 37)]) }
        for bytes in junk { _ = await engine.request(.midiPlay(device: "TC In", bytes: bytes)) }
        try await play(0.1)
        XCTAssertTrue(running(one) || paused(one), "the show goes on")
        try await mtc("TC In", from: "1:00:05:00", seconds: 1)
        await soon("the list reads the code again") { self.store.timecodeInputs[self.shownList]?.state == .running }
        XCTAssertTrue(running(one))
    }

    /// Show Mode and the engine under stress, on LTC: an input that carries sound but no code (a steady level)
    /// starts no cue and says it cannot be read on the tab, in the status window and in the Warnings list; good code
    /// then fires the cue and clears it; its device unplugged reads as missing, the list keeping its patch.
    func testShowModeAndTheEngineUnderStressOnLtc() async throws {
        guard case .success = await engine.request(.inputPlug(name: "Desk In", channels: 2)) else {
            return XCTFail("input")
        }
        try await newWorkspace()
        let cue = try await timecodeCue(at: "1:00:00:00")
        await showTimecodeTab()
        listPane.syncCheck.performClick(nil)
        choose(listPane.kindPopup, loc("timecode.kind.ltc"))
        await soon("LTC") { self.listTimecode().kind == .ltc && self.listPane.sourcePopup.numberOfItems > 1 }
        let title = try XCTUnwrap(listPane.sourcePopup.itemTitles.first { $0.contains("Desk In") })
        choose(listPane.sourcePopup, title)
        await soon("follows the input") { self.listTimecode().follows }
        let patch = listTimecode().inputPatch
        wc.setShowMode(true)
        app.showTimecodeStatus()
        addTeardownBlock { @MainActor in self.app?.timecodeStatus.window?.close() }
        try await play(0.3)
        XCTAssertEqual(listPane.stateLabel.stringValue, loc("timecode.state.notSynced"), "not yet")
        try await play(0.7)
        XCTAssertFalse(running(cue), "no cue starts")
        await soon("the tab says it cannot be read") {
            self.listPane.stateLabel.stringValue == loc("timecode.problem.unreadable")
        }
        await soon("so does the status window") {
            self.incomingCells().first?.contains { $0.contains(loc("timecode.problem.unreadable")) } == true
        }
        let problemCell = try XCTUnwrap(
            app.timecodeStatus.incomingTable.view(atColumn: 2, row: 0, makeIfNecessary: true) as? TwoLineCell)
        XCTAssertEqual(problemCell.second.textColor, MarkColour.caution, "the tab's colour")
        // The column ends inside the window, so the reason is cut there with its ellipsis.
        let table = app.timecodeStatus.incomingTable
        let visible = try XCTUnwrap(table.enclosingScrollView).contentView.bounds.width
        XCTAssertLessThanOrEqual(table.rect(ofColumn: table.numberOfColumns - 1).maxX, visible + 0.5)
        let unreadable = try XCTUnwrap(WarningRows.make(store: store).first { $0.cue == cue })
        XCTAssertTrue(unreadable.detail.contains(loc("timecode.problem.unreadable")), unreadable.detail)
        await ltc("0:59:59:15")
        try await playUntil("good code fires the cue") { self.running(cue) }
        await soon("the warning goes") { !WarningRows.make(store: self.store).contains { $0.cue == cue } }
        XCTAssertNotEqual(listPane.stateLabel.stringValue, loc("timecode.problem.unreadable"))
        guard case .success = await engine.request(.inputUnplug(name: "Desk In")) else { return XCTFail("unplug") }
        await soon("the source is missing") {
            self.listPane.stateLabel.stringValue == loc("timecode.problem.source_missing")
        }
        XCTAssertEqual(listTimecode().inputPatch, patch, "the list keeps its patch")
        let warning = try XCTUnwrap(WarningRows.make(store: store).first { $0.cue == cue })
        XCTAssertTrue(warning.detail.contains(loc("timecode.problem.source_missing")), warning.detail)
    }

    /// Two lists, two sources: each follows its own MIDI input, the status window lists both, the monitor shows
    /// the one that started last, and stopping one leaves the other running.
    func testTwoListsTwoSources() async throws {
        try await newWorkspace()
        let first = shownList
        let a = try await timecodeCue(at: "1:00:00:00")
        await syncToMtc("TC A")
        wc.sidebar.newListButton.performClick(nil)
        await soon("a second list") { self.store.model?.cueLists.count == 2 && self.shownList != first }
        let second = shownList
        let b = try await timecodeCue(at: "2:00:00:00")
        await syncToMtc("TC B")
        // The first list leaves its cues playing when its code stops, so one source can run after the other.
        wc.cueList.showList(first)
        await soon("the first list shown") { self.shownList == first }
        await showTimecodeTab()
        choose(listPane.onStopPopup, loc("timecode.onStop.nothing"))
        await soon("A leaves its cues playing") { self.listTimecode(first).onStop == .nothing }
        app.showTimecodeStatus()
        addTeardownBlock { @MainActor in self.app?.timecodeStatus.window?.close() }
        try await mtc("TC A", from: "0:59:59:20", seconds: 1)
        try await mtc("TC B", from: "1:59:59:20", seconds: 1)
        await soon("each list follows its own source") { self.running(a) && self.running(b) }
        await soon("both listed") { self.app.timecodeStatus.incoming.count == 2 }
        XCTAssertTrue(app.timecodeStatus.monitorText.code.hasPrefix("2:00:00"), app.timecodeStatus.monitorText.code)
        try await mtc("TC B", from: "2:00:00:20", seconds: 0.5)
        try await play(0.5)
        await soon("B stopped and paused, A untouched") { self.paused(b) }
        XCTAssertTrue(running(a))
        XCTAssertNotEqual(store.timecodeInputs[second]?.state, .running, "B no longer reads code")
    }

    /// Override Controls' timecode input switch: off, MTC starts nothing and the footer says so while the Timecode
    /// Status window still shows the code; on again, the list takes the code up as if it had just begun.
    func testTheTimecodeInputSwitchHoldsIncomingTimecodeBack() async throws {
        try await newWorkspace()
        let one = try await timecodeCue(at: "1:00:00:00")
        await syncToMtc("TC In")
        app.showOverrideControls()
        app.showTimecodeStatus()
        addTeardownBlock { @MainActor in
            self.app?.overrides.panel?.close()
            self.app?.timecodeStatus.window?.close()
        }
        await soon("the switch follows the engine") {
            try? await self.play(0.3)
            return self.app.overrides.timecodeInputSwitch.isEnabled
        }
        app.overrides.timecodeInputSwitch.performClick(nil)
        await soon("the footer says so") {
            try? await self.play(0.3)
            return self.wc.footer.overrideLabel.stringValue == loc("footer.overrideTimecodeInput")
                && !self.wc.footer.overrideLabel.isHidden
        }
        XCTAssertEqual(app.overrides.timecodeInputSwitch.state, .off)
        XCTAssertEqual(app.overrides.timecodeSwitch.state, .on, "the output switch is its own")
        try await mtc("TC In", from: "0:59:59:00", seconds: 1.5)
        XCTAssertFalse(running(one), "nothing starts")
        await soon("the status window shows what arrives") {
            self.app.timecodeStatus.incoming.first?.state == .running
        }
        XCTAssertTrue(
            incomingCells().first?.contains { $0.hasPrefix(loc("timecodeStatus.inputOff")) } == true,
            "\(incomingCells())")
        app.overrides.timecodeInputSwitch.performClick(nil)
        await soon("the footer clears") {
            try? await self.play(0.3)
            return self.wc.footer.overrideLabel.isHidden
        }
        try await mtc("TC In", from: "1:00:01:00", seconds: 1)
        await soon("cue 1 starts, by the list's on-start choice") { self.running(one) }
    }

    // MARK: LTC, fed to a virtual input by the engine's test-support `input_ltc`

    /// LTC at 30 fps non-drop from `from` on `channel` of the virtual input "Desk In" from now on, running on with
    /// device time; nil: the steady level again, which carries no code.
    func ltc(_ from: String?, channel: Int = 1, line: UInt = #line) async {
        let code = from.map { InputLtcCode(rate: .fps30nd, startFrame: TimecodeRate.fps30nd.index(of: $0) ?? -1) }
        guard case .success = await engine.request(.inputLtc(name: "Desk In", channel: channel, code: code)) else {
            return XCTFail("the engine took the LTC", line: line)
        }
    }

    /// A new workspace made with the two-channel input "Desk In" plugged in (so it has an input patch on it),
    /// and Wait cues of `waits` (trigger label, seconds), each set on its Triggers tab.
    func ltcWorkspace(_ waits: [(String, Double)]) async throws -> [ModelID] {
        guard case .success = await engine.request(.inputPlug(name: "Desk In", channels: 2)) else {
            XCTFail("input")
            return []
        }
        try await newWorkspace()
        var ids: [ModelID] = []
        for (at, secs) in waits {
            let id = try await timecodeCue(at: at)
            await wc.editor.setProperty(.duration(secs), of: [id])
            await soon("\(secs) s long") { self.store.model?.cue(id)?.raw["kind"]?["duration"]?.doubleValue == secs }
            ids.append(id)
        }
        return ids
    }

    /// The shown list follows LTC on `channel` of the workspace's input patch, set on its Timecode tab.
    func syncToLtc(channel: Int = 1) async throws {
        await showTimecodeTab()
        listPane.syncCheck.performClick(nil)
        await soon("synced") { self.listTimecode().sync }
        choose(listPane.kindPopup, loc("timecode.kind.ltc"))
        await soon("LTC") { self.listTimecode().kind == .ltc && self.listPane.sourcePopup.numberOfItems > 1 }
        let title = try XCTUnwrap(listPane.sourcePopup.itemTitles.first { $0.contains("Desk In") })
        choose(listPane.sourcePopup, title)
        await soon("as many channels as the device has") { self.listPane.channelPopup.numberOfItems == 2 }
        choose(listPane.channelPopup, String(format: loc("timecode.channelN"), channel))
        await soon("follows the input") { self.listTimecode().follows && self.listTimecode().channel == channel }
    }

    func elapsed(_ id: ModelID) -> Double { store.progress[id]?.elapsed ?? 0 }

    /// Device time moves on a tenth at a time until `done`, for at most `seconds`.
    func playUntil(
        _ what: String, within seconds: Double = 10, line: UInt = #line, _ done: @escaping @MainActor () -> Bool
    ) async throws {
        var left = seconds
        while !done() && left > 0 {
            try await play(0.1)
            left -= 0.1
        }
        let ok = done()
        XCTAssertTrue(ok, what, line: line)
    }

    /// Play LTC in and see the cues fire: each cue starts on its frame, drawn playing in the list and Active Cues;
    /// the tab reads in sync with the code, and the status window lists the list running.
    func testPlayLtcInAndSeeTheCuesFire() async throws {
        let ids = try await ltcWorkspace([("1:00:00:00", 5), ("1:00:10:00", 5), ("1:00:20:00", 5)])
        try await syncToLtc()
        app.showTimecodeStatus()
        addTeardownBlock { @MainActor in self.app?.timecodeStatus.window?.close() }
        await ltc("0:59:58:00")
        try await play(1.5)
        XCTAssertFalse(running(ids[0]), "not before its frame")
        try await playUntil("cue 1 on its frame") { self.running(ids[0]) }
        let frame = try XCTUnwrap(store.timecodeInputs[shownList]?.frame)
        let at = try XCTUnwrap(TimecodeRate.fps30nd.index(of: "1:00:00:00"))
        XCTAssertTrue(Int(frame) >= at && Int(frame) <= at + 4, TimecodeRate.fps30nd.label(of: Int(frame)))
        XCTAssertEqual(status(ids[0]), loc("cue.state.running"), "drawn playing in the list")
        XCTAssertTrue(wc.sidebar.activeCues.contains(ids[0]), "listed in Active Cues")
        XCTAssertFalse(running(ids[1]) || running(ids[2]))
        await soon("in sync, the code shown") {
            self.listPane.stateLabel.stringValue.hasPrefix(loc("timecode.state.running"))
        }
        await soon("the status window lists it running") { self.app.timecodeStatus.incoming.first?.state == .running }
        let row = try XCTUnwrap(incomingCells().first)
        XCTAssertTrue(row[1].contains("LTC") && row[1].contains("Desk In"), "\(row)")
        try await play(9)
        try await playUntil("cue 2 on its frame") { self.running(ids[1]) }
        try await play(9)
        try await playUntil("cue 3 on its frame") { self.running(ids[2]) }
        XCTAssertFalse(running(ids[0]), "cue 1 ran its five seconds")
    }

    /// The engine ends mid-sync (a crash): until it is back, the tab no longer reads in sync and the status window
    /// shows no code, as no cue is shown playing.
    func testAnEngineGoneMidSyncLeavesNoListInSync() async throws {
        let ids = try await ltcWorkspace([("1:00:00:00", 30)])
        try await syncToLtc()
        app.showTimecodeStatus()
        addTeardownBlock { @MainActor in self.app?.timecodeStatus.window?.close() }
        await ltc("0:59:59:20")
        try await playUntil("cue 1 runs") { self.running(ids[0]) }
        await soon("in sync") { self.listPane.stateLabel.stringValue.hasPrefix(loc("timecode.state.running")) }
        engine.kill()
        app.session.engineRunEnded()
        await soon("not in sync") { self.listPane.stateLabel.stringValue == loc("timecode.state.notSynced") }
        XCTAssertTrue(store.timecodeInputs.isEmpty)
        await soon("the status window shows no code") {
            self.app.timecodeStatus.incoming.first?.state == nil
                && self.app.timecodeStatus.incoming.first?.code == loc("timecode.noFrame")
        }
        XCTAssertFalse(running(ids[0]))
    }

    /// Start in the middle: a new list starts every earlier cue; "start a passed cue only if still running", chosen
    /// on the tab, starts only what would still be running, from where it would be, and a cue ahead waits for its frame.
    func testStartInTheMiddleOnStartRule() async throws {
        // A ends at 1:00:05, B still runs at 1:00:15, C lies ahead.
        let ids = try await ltcWorkspace([("1:00:00:00", 5), ("1:00:10:00", 20), ("1:00:20:00", 5)])
        try await syncToLtc()
        XCTAssertEqual(listPane.onStartPopup.titleOfSelectedItem, loc("timecode.onStart.all_earlier"))
        choose(listPane.onStartPopup, loc("timecode.onStart.do_not_start"))
        await soon("do not start") { self.listTimecode().onStart == .doNotStart }
        await ltc("1:00:15:00")
        try await playUntil("B seeks in") { self.running(ids[1]) }
        try await play(0.3)
        XCTAssertTrue(elapsed(ids[1]) > 5 && elapsed(ids[1]) < 6, "B from where it would be: \(elapsed(ids[1]))")
        XCTAssertFalse(store.played.contains(ids[0]), "A ended before: not started")
        XCTAssertFalse(running(ids[2]), "C waits for its frame")
        try await playUntil("C on its frame") { self.running(ids[2]) }

        // All earlier, the new list's choice: the same code starts A too (its run is over, so it ends at once).
        let again = try await ltcWorkspace([("1:00:00:00", 5), ("1:00:10:00", 20), ("1:00:20:00", 5)])
        try await syncToLtc()
        await ltc("1:00:15:00")
        try await playUntil("B seeks in") { self.running(again[1]) }
        await soon("A was started") { self.store.played.contains(again[0]) }
        XCTAssertFalse(running(again[2]))
    }

    /// Start in the middle on MTC that begins with a full frame, the passed-cue choice made on the tab (QLab 5 manual
    /// pp. 134-135: such a cue still starts when its run would still be going): code at 1:00:21 starts the 5-second
    /// cue of 1:00:20 one second in and leaves the ended ones idle; code at 1:00:26, after its run, starts none.
    func testStartInTheMiddleOnAFullFrameStartsOnlyACueStillRunning() async throws {
        for (from, finaleRuns) in [("1:00:21:00", true), ("1:00:26:00", false)] {
            let ids = try await ltcWorkspace([("1:00:00:00", 5), ("1:00:10:00", 5), ("1:00:20:00", 5)])
            if finaleRuns {
                await syncToMtc("TC In")
            } else {
                // TC In is plugged in already.
                await showTimecodeTab()
                listPane.syncCheck.performClick(nil)
                await soon("synced") { self.listTimecode().sync }
                choose(listPane.sourcePopup, "TC In")
                await soon("follows TC In") { self.listTimecode().midiDevice == "TC In" }
            }
            choose(listPane.onStartPopup, loc("timecode.onStart.do_not_start"))
            await soon("chosen") { self.listTimecode().onStart == .doNotStart }
            try await mtc("TC In", from: from, seconds: 1, full: true)
            try await play(0.3)
            XCTAssertFalse(
                store.played.contains(ids[0]) || store.played.contains(ids[1]), "\(from): ended cues stay idle")
            if finaleRuns {
                try await playUntil("\(from): the cue still running starts") { self.running(ids[2]) }
                XCTAssertTrue(
                    elapsed(ids[2]) > 1 && elapsed(ids[2]) < 2.5, "from where it would be: \(elapsed(ids[2]))")
            } else {
                XCTAssertFalse(store.played.contains(ids[2]), "\(from): its run is over, so it stays idle")
            }
        }
    }

    /// Timecode jumps and runs backward: forward past a cue starts it by the on-start choice and not the one
    /// already run; back before a cue that has ended stops nothing and starts it again on its frame.
    func testTimecodeJumpsAndRunsBackward() async throws {
        let ids = try await ltcWorkspace([("1:00:00:00", 3.8), ("1:00:10:00", 30), ("1:00:40:00", 30)])
        try await syncToLtc()
        await ltc("0:59:59:00")
        try await playUntil("cue 1 runs") { self.running(ids[0]) }
        await ltc("1:00:20:00")
        try await playUntil("cue 2 started by the jump") { self.running(ids[1]) }
        XCTAssertGreaterThan(elapsed(ids[1]), 9)
        try await play(4)
        XCTAssertFalse(running(ids[0]), "cue 1 ran once and ended")
        await ltc("0:59:59:00")
        try await play(0.5)
        XCTAssertTrue(running(ids[1]), "a playing cue after the new time plays on")
        try await playUntil("cue 1 again on its frame") { self.running(ids[0]) }
        XCTAssertEqual(status(ids[1]), loc("cue.state.running"))
        XCTAssertFalse(running(ids[2]))
        XCTAssertEqual(store.timecodeInputs[shownList]?.state, .running)
    }

    /// Timecode returns after a stop: back at the same time the paused cue resumes where it was; a cue the operator
    /// stopped is not resumed but started by the on-start choice from where it would be; back at another time the
    /// paused cue is seeked there.
    func testTimecodeReturnsAfterAStop() async throws {
        let ids = try await ltcWorkspace([("1:00:00:00", 60), ("1:00:01:00", 60)])
        try await syncToLtc()
        await ltc("0:59:59:00")
        try await play(3)
        XCTAssertTrue(running(ids[0]) && running(ids[1]))
        await ltc(nil)
        try await playUntil("paused by the stop") { self.paused(ids[0]) && self.paused(ids[1]) }
        XCTAssertEqual(status(ids[0]), loc("cue.state.paused"))
        let held = elapsed(ids[0])
        guard case .success = await store.transport(.stop(cue: ids[1], fadeOut: nil)) else { return XCTFail("stop") }
        await soon("cue 2 stopped") { self.store.cueStates[ids[1]]?.state == .idle }
        await ltc("1:00:02:01")
        try await playUntil("cue 1 resumes") { self.running(ids[0]) }
        XCTAssertLessThan(abs(elapsed(ids[0]) - held), 1, "resumed, not moved")
        try await playUntil("cue 2 started by the on-start choice") { self.running(ids[1]) }
        XCTAssertLessThan(elapsed(ids[1]), 2)
        await ltc(nil)
        try await playUntil("paused again") { self.paused(ids[0]) }
        await ltc("1:00:30:00")
        try await playUntil("both run at the new time") { self.running(ids[0]) && self.running(ids[1]) }
        try await play(0.3)
        XCTAssertGreaterThan(elapsed(ids[0]), 29)
        XCTAssertGreaterThan(elapsed(ids[1]), 28)
    }

    /// A client that comes later (the app relaunched) shows each list's status as the engine has it, with nothing
    /// about it changing; one connected again after the list stopped following meanwhile drops what it showed.
    func testALaterAppShowsEachListsTimecodeStatus() async throws {
        let ids = try await ltcWorkspace([("1:00:00:00", 5)])
        try await syncToLtc()
        try await play(1)
        await soon("unreadable") { self.store.timecodeInputs[self.shownList]?.problem == .unreadable }
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) })
        let later = AppController(session: session, scheduler: ManualScheduler())
        later.beep = {}
        addTeardownBlock { @MainActor in later.closeAllWindows() }
        session.start()
        await assertEventually("the later app has the workspace") { later.windows[self.doc]?.store.model != nil }
        let other = try XCTUnwrap(later.windows[doc])
        await soon("its status, with nothing changed") {
            other.store.timecodeInputs[self.shownList]?.problem == .unreadable
        }
        let warning = try XCTUnwrap(WarningRows.make(store: other.store).first { $0.cue == ids[0] })
        XCTAssertTrue(warning.detail.contains(loc("timecode.problem.unreadable")), warning.detail)

        // Away while the later app turns the list's sync off: back, the status it showed goes.
        store.client.stop()
        let list = shownList
        other.inspector.showCueList(list)
        other.inspector.cueListView.choose(CueListInspectorView.timecode)
        other.window?.layoutIfNeeded()
        other.inspector.cueListView.timecodePane.syncCheck.performClick(nil)
        await soon("sync off") { other.store.model?.cueLists.first?.timecodeSettings.sync == false }
        store.client.start()
        await soon("connected again, the list shows no status") {
            self.store.client.state == .connected && self.store.timecodeInputs[self.shownList] == nil
        }
        XCTAssertFalse(WarningRows.make(store: store).contains { $0.cue == ids[0] })
    }
}
