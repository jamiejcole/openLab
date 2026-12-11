// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// (CUE-02, CT-14, CT-20): a Wait or Fade cue's duration and a Load cue's time are typed in
/// the inspector or, for the duration, in the cue list's Duration column (QLab 5, manual pp. 94-95,
/// 124-127, 131-132, 680-681). Bad text is refused with a message and never sent; good text goes
/// to the engine as the `duration` / `load_to_time` properties.
@MainActor
final class DurationEditingTests: XCTestCase {
    typealias H = CueListHarness
    typealias SendLog = CueEditingTests.SendLog

    static let wait: ModelID = "00000000-0000-0000-0000-000000000030"
    static let load: ModelID = "00000000-0000-0000-0000-000000000031"

    static let nested: ModelID = "00000000-0000-0000-0000-000000000040"

    /// A new cue of `kind` as the app adds one, with an id, number, name and kind fields.
    static func newCue(
        _ kind: NewCueKind, id: ModelID, number: String, name: String, _ fields: [String: JSONValue]
    ) throws -> JSONValue {
        var cue = try XCTUnwrap(kind.cueJSON(id: id, patch: nil))
        var k = try XCTUnwrap(cue["kind"])
        for (f, v) in fields { k.set(f, v) }
        cue.set("kind", k)
        cue.set("number", .string(number))
        cue.set("name", .string(name))
        return cue
    }

    static func extraCues() throws -> [JSONValue] {
        [
            try newCue(.wait, id: wait, number: "3", name: "Hold", ["duration": .double(2)]),
            try newCue(
                .load, id: load, number: "4", name: "Cue up",
                ["target": .string(H.intro.raw), "load_to_time": .double(1.5)]),
        ]
    }

    /// The demo show with a 2 s Wait cue and a Load cue (Intro to 1.5 s) after it, with no engine.
    static func snapshot() throws -> JSONValue {
        var s = try H.demoSnapshot()
        var lists = s["workspace"]?["cue_lists"]?.arrayValue ?? []
        lists[0].set("cues", .array((lists[0]["cues"]?.arrayValue ?? []) + (try extraCues())))
        s["workspace"]?.set("cue_lists", .array(lists))
        return s
    }

    /// The same on the real engine: the demo show, the Wait and Load cues added to it by command
    /// (`nestedWait`: and a 3 s Wait 2.4 at the end of the group). `engine`: one of the test's own.
    static func openRig(nestedWait: Bool = false, on engine: TestEngine? = nil) async throws -> Rig {
        let rig = try await Rig.open("Demo", on: engine)
        let list = TestSnapshots.mainList
        let extra = try extraCues()
        var adds: [Command] = [
            .addCue(extra[0], list: list, parent: nil, index: 3), .addCue(extra[1], list: list, parent: nil, index: 4),
        ]
        if nestedWait {
            let w = try newCue(.wait, id: nested, number: "2.4", name: "Nested hold", ["duration": .double(3)])
            adds.append(.addCue(w, list: list, parent: H.group, index: 3))
        }
        let added = await rig.store.send(command: try XCTUnwrap(Command.transaction(adds)))
        guard case .success = added else { throw TestEngineError.refused("\(added)") }
        return rig
    }

    private func cue(_ kind: JSONValue, id: ModelID = "c") -> Cue {
        let json = TestSnapshots.cueJSON(id: id.raw, number: nil, name: "", kind: kind)
        return try! Cue(json: json)
    }

    private func wire(_ c: Command?) -> JSONValue? { c.flatMap { JSONValue.parse((try? $0.json.text()) ?? "") } }

    private func property(_ id: ModelID, _ type: String, _ value: String) -> JSONValue? {
        JSONValue.parse(#"{"type":"set_cue_property","id":"\#(id)","property":{"type":"\#(type)","value":\#(value)}}"#)
    }

    // MARK: Parsing and the pure rules

    /// QLab's own examples (manual pp. 131-132): 100 s shows as 01:40, 65:02.5 as 1:05:02.5.
    func testTimeEntryFollowsQLabsExamples() {
        XCTAssertEqual(CueTime.parse("100"), 100)
        XCTAssertEqual(CueTime.format(100), "01:40.00")
        XCTAssertEqual(CueTime.parse("65:02.5"), 3902.5)
        XCTAssertEqual(CueTime.format(3902.5), "1:05:02.50")
        XCTAssertEqual(CueTime.parse("1:05:02.5"), 3902.5)
        XCTAssertEqual(CueTime.parse("0.0015"), 0.002, "rounded to the millisecond")
    }

    func testDurationCommandForWaitAndFade() throws {
        let wait = cue(.object(["type": .string("wait"), "duration": .double(2)]))
        let fade = cue(.object(["type": .string("fade"), "duration": .double(5), "target": .null]))
        for (c, text, seconds) in [
            (wait, "90", "90"), (wait, "0:02.5", "2.5"), (fade, "0", "0"), (fade, "24:00:00", "86400"),
        ] {
            let made = try InspectorEdit.durationCommand(text: text, cue: c).get()
            XCTAssertEqual(wire(made), property("c", "duration", seconds), text)
        }
        XCTAssertNil(try InspectorEdit.durationCommand(text: "2", cue: wait).get(), "the same duration sends nothing")
        XCTAssertNil(try InspectorEdit.durationCommand(text: "00:05.00", cue: fade).get())
    }

    func testDurationRejects() {
        let wait = cue(.object(["type": .string("wait"), "duration": .double(2)]))
        for text in ["", "soon", "-1", "+1", "1e3", "nan", "inf", "1:60", "24:00:00.001", "99999999999999999999"] {
            XCTAssertEqual(InspectorEdit.durationCommand(text: text, cue: wait), .failure(.invalidTime), text)
        }
        XCTAssertEqual(InspectorEdit.durationCommand(text: "1,5", cue: wait), .failure(.decimalComma))
        for kind in ["memo", "start", "load", "group"] {
            XCTAssertEqual(
                InspectorEdit.durationCommand(text: "1", cue: cue(.object(["type": .string(kind)]))),
                .failure(.noEditableDuration), kind)
        }
        XCTAssertEqual(
            InspectorEdit.durationCommand(text: "1", cue: cue(TestSnapshots.audioKind("a.wav"))),
            .failure(.noEditableDuration), "an Audio cue's duration comes from its file")
    }

    func testLoadTimeCommandAndRejects() async throws {
        let rig = try Rig.offline(Self.snapshot())
        let model = try XCTUnwrap(rig.store.model)
        let load = try XCTUnwrap(model.cue(Self.load))
        let made = try InspectorEdit.command(.loadTime, text: "1:30", cue: load, model: model).get()
        XCTAssertEqual(wire(made), property(Self.load, "load_to_time", "90"))
        XCTAssertNil(try InspectorEdit.command(.loadTime, text: "1.5", cue: load, model: model).get())
        // A leading minus counts back from the target's end (QLab 5).
        for text in ["-10", " -0:10"] {
            let back = try InspectorEdit.command(.loadTime, text: text, cue: load, model: model).get()
            XCTAssertEqual(wire(back), property(Self.load, "load_to_time", "-10"), text)
        }
        // A refused load time has its own message, with its real range (minus included).
        for text in ["-x", "--5", "-", "-99999999", "25:00:00"] {
            XCTAssertEqual(
                InspectorEdit.command(.loadTime, text: text, cue: load, model: model), .failure(.invalidLoadTime),
                text)
        }
        XCTAssertEqual(InspectorEdit.command(.loadTime, text: "2,5", cue: load, model: model), .failure(.decimalComma))
        let wait = try XCTUnwrap(model.cue(Self.wait))
        XCTAssertEqual(InspectorEdit.command(.loadTime, text: "1", cue: wait, model: model), .failure(.noLoadTime))
        XCTAssertEqual(InspectorEdit.display(.loadTime, cue: load, model: model), "00:01.500")
        XCTAssertEqual(InspectorEdit.display(.loadTime, cue: wait, model: model), "")
        XCTAssertEqual(InspectorEdit.display(.duration, cue: wait, model: model), "00:02.000")
        XCTAssertEqual(InspectorEdit.display(.duration, cue: load, model: model), "00:00.000")
    }

    func testEveryRejectionHasAMessage() {
        let all: [InspectorEdit.Rejection] = [
            .invalidTime, .decimalComma, .duplicateNumber, .unknownTarget, .selfTarget, .notApplicable,
            .noEditableDuration, .noLoadTime, .invalidLoadTime,
        ]
        for r in all { XCTAssertNotEqual(loc(r.messageKey), r.messageKey, "\(r) has no string") }
    }
}

/// The inspector's Duration field (Basics) and Load Time tab on the real engine.
@MainActor
final class InspectorDurationTests: XCTestCase {
    private var rig: Rig!
    private var vc: InspectorViewController!
    private var window: NSWindow!
    private var log: CueEditingTests.SendLog!

    override func setUp() async throws {
        rig = try await DurationEditingTests.openRig()
        vc = InspectorViewController(store: rig.store)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = vc.view
        // The inspector reads where the patches play when it loads; that is not an edit under test.
        await assertEventually("the inspector's first read of where the patches play") { self.vc.patchReading == nil }
        log = CueEditingTests.SendLog(rig)
    }

    override func tearDown() async throws {
        window?.close()
        (window, vc, rig, log) = (nil, nil, nil, nil)
    }

    private func edit(_ field: InspectorField, _ text: String) {
        vc.field(field)?.stringValue = text
        vc.commit(field)
    }

    private func kind(_ id: ModelID) -> JSONValue? { rig.store.model?.cue(id)?.raw["kind"] }

    private func tabs() -> [String] { vc.tabView.tabViewItems.compactMap { $0.identifier as? String } }

    func testWaitDurationIsEditedInTheBasicsTab() async {
        vc.setSelection([DurationEditingTests.wait])
        XCTAssertTrue(vc.durationField.isEnabled)
        XCTAssertEqual(vc.durationField.stringValue, "00:02.000")
        edit(.duration, "90")
        XCTAssertEqual(vc.durationField.stringValue, "01:30.000", "what will be stored, at once")
        await assertEventually("the engine's echo") {
            self.kind(DurationEditingTests.wait)?["duration"]?.doubleValue == 90
        }
        XCTAssertEqual(vc.durationField.stringValue, "01:30.000")
        XCTAssertEqual(log.sent, 1, "one property sent")
        XCTAssertFalse(tabs().contains("loadTime"))
    }

    func testFadeDurationInBasicsSendsTheDurationAlone() async {
        vc.setSelection([CueListHarness.fade])
        XCTAssertTrue(vc.durationField.isEnabled)
        let before = kind(CueListHarness.fade)
        edit(.duration, "0:03")
        await assertEventually { self.kind(CueListHarness.fade)?["duration"]?.doubleValue == 3 }
        var after = kind(CueListHarness.fade)
        after?.set("duration", before?["duration"] ?? .null)
        XCTAssertEqual(after, before, "the rest of the kind is as it was")
        await assertEventually("the Fade tab follows") { self.vc.fadeSettings.durationField.stringValue == "00:03.000" }
    }

    func testALoopingAudioCueShowsItsOnePassLengthInTheInspector() async throws {
        let intro = CueListHarness.intro
        await assertEventually("the probe") { self.rig.store.mediaDurations[intro]?.trimmed != nil }
        let media = try XCTUnwrap(rig.store.mediaDurations[intro])
        XCTAssertNil(media.duration, "the Demo's Intro loops until devamped")
        vc.setSelection([intro])
        await assertEventually("the field") {
            self.vc.durationField.stringValue == CueTime.precise(media.trimmed ?? -1)
        }
        XCTAssertFalse(vc.durationField.isEnabled, "read-only: it comes from the file")
        XCTAssertNotEqual(vc.durationField.stringValue, "")
        guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        await assertEventually("running") { self.rig.store.cueStates[intro]?.state == .running }
        XCTAssertEqual(vc.durationField.stringValue, CueTime.precise(media.trimmed ?? -1), "while running")
    }

    /// The length changes while the cue stays selected: the field follows the engine's new probe answer.
    func testTheInspectorDurationFollowsALoopingCuesNewLengthWhileSelected() async throws {
        let intro = CueListHarness.intro
        await assertEventually("the probe") { self.rig.store.mediaDurations[intro]?.trimmed != nil }
        vc.setSelection([intro])
        let before = try XCTUnwrap(rig.store.mediaDurations[intro]?.trimmed)
        await assertEventually("the field") { self.vc.durationField.stringValue == CueTime.precise(before) }
        let end = before / 2
        let trim = Command.setProperty(intro, .kindFields(["end_time": .double(end)]))
        guard case .success = await rig.store.send(command: trim) else { return XCTFail("trim") }
        await assertEventually("the new length") {
            self.rig.store.mediaDurations[intro]?.trimmed == end
                && self.vc.durationField.stringValue == CueTime.precise(end)
        }
    }

    func testOtherCuesHaveNoDurationToType() async {
        for id in [DurationEditingTests.load, CueListHarness.group] {
            vc.setSelection([id])
            XCTAssertFalse(vc.durationField.isEnabled, "\(id)")
            XCTAssertEqual(vc.durationField.stringValue, "00:00.000", "\(id): zero time, off, as the list reads it")
        }
        // Reached anyway (a stale field): refused with a message, nothing sent.
        vc.setSelection([CueListHarness.intro])
        log.reset()
        edit(.duration, "5")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.noDuration"))
        await settle()
        XCTAssertEqual(log.sent, 0)
    }

    func testInvalidDurationIsRefusedWithoutSending() async {
        vc.setSelection([DurationEditingTests.wait])
        log.reset()
        for (text, key) in [
            ("soon", "inspector.invalid.time"), ("-2", "inspector.invalid.time"),
            ("25:00:00", "inspector.invalid.time"),
            ("1,5", "inspector.invalid.decimalComma"),
        ] {
            edit(.duration, text)
            XCTAssertEqual(vc.durationField.stringValue, "00:02.000", text)
            XCTAssertEqual(vc.messageLabel.stringValue, loc(key), text)
        }
        await settle()
        XCTAssertEqual(log.sent, 0)
        XCTAssertEqual(kind(DurationEditingTests.wait)?["duration"]?.doubleValue, 2)
    }

    func testLoadTimeTabForLoadCuesOnly() async {
        vc.setSelection([DurationEditingTests.load])
        XCTAssertTrue(tabs().contains("loadTime"))
        XCTAssertEqual(vc.loadTimeField.stringValue, "00:01.500")
        edit(.loadTime, "1:30")
        await assertEventually { self.kind(DurationEditingTests.load)?["load_to_time"]?.doubleValue == 90 }
        // A refused entry names the field's own range, minus included.
        for text in ["-", "--2", "-99999999"] {
            edit(.loadTime, text)
            XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.loadTime"), text)
            XCTAssertEqual(vc.loadTimeField.stringValue, "01:30.000", text)
        }
        vc.setSelection([DurationEditingTests.wait])
        XCTAssertFalse(tabs().contains("loadTime"))
    }

    /// Flow: a Load cue with a negative load time loads its target that long before its end. The
    /// operator types the time with a minus; the engine stores it and the field shows it so.
    func testALoadCueWithANegativeLoadTimeLoadsItsTargetBeforeItsEnd() async {
        let (load, wait) = (DurationEditingTests.load, DurationEditingTests.wait)
        // The Load cue aims at the 2 s Wait cue, made 10 s long: a known end.
        guard case .success = await rig.store.setProperty(load, .target(wait)),
            case .success = await rig.store.setProperty(wait, .duration(10))
        else { return XCTFail("set up") }
        vc.setSelection([load])
        edit(.loadTime, "-2")
        await assertEventually("the engine's echo") { self.kind(load)?["load_to_time"]?.doubleValue == -2 }
        XCTAssertEqual(vc.loadTimeField.stringValue, "-00:02.000")
        XCTAssertEqual(vc.messageLabel.stringValue, "")
        guard case .success = await rig.store.goFrom(list: TestSnapshots.mainList, cue: load)
        else { return XCTFail("go") }
        await assertEventually("the target is loaded") { self.rig.store.cueStates[wait]?.state == .loaded }
        guard case .success = await rig.store.transport(.start(cue: wait)) else { return XCTFail("start") }
        // The load's own progress message (the loaded cue's time) went out on this sample: the
        // running cue's first comes a report period of device time later.
        try? await rig.advance(0.1)
        // Loaded 8 s in: the row counts from 8 s with 2 s left, not from the top.
        await assertEventually("the row's progress") { self.rig.store.progress[wait] != nil }
        let shown = rig.store.progress[wait]
        XCTAssertGreaterThanOrEqual(shown?.elapsed ?? 0, 7.9, "\(String(describing: shown))")
        XCTAssertLessThanOrEqual(shown?.remaining ?? 99, 2.1, "\(String(describing: shown))")

        // An Audio target: the Demo's Intro, which loops until devamped, counts back from one
        // pass (QLab 5.6.5). Started, it plays from a quarter second before that pass ends, not
        // from the top.
        let intro = CueListHarness.intro
        guard case .success = await rig.store.stopAll(),
            case .success = await rig.store.setProperty(load, .target(intro))
        else { return XCTFail("retarget") }
        await assertEventually("the probe") { self.rig.store.mediaDurations[intro]?.trimmed != nil }
        let pass = rig.store.mediaDurations[intro]?.trimmed ?? 0
        edit(.loadTime, "-0.25")
        await assertEventually("the new time") { self.kind(load)?["load_to_time"]?.doubleValue == -0.25 }
        guard case .success = await rig.store.goFrom(list: TestSnapshots.mainList, cue: load)
        else { return XCTFail("go again") }
        await assertEventually("the Intro is loaded") { self.rig.store.cueStates[intro]?.state == .loaded }
        guard case .success = await rig.store.transport(.start(cue: intro)) else { return XCTFail("start Intro") }
        try? await rig.advance(0.1)
        await assertEventually("the Intro's progress") { (self.rig.store.progress[intro]?.position ?? 0) > 0 }
        // A tenth of a second after its start it is 0.15 s before the end of a pass, not near 0.1 s.
        let at = rig.store.progress[intro]?.position ?? 0
        XCTAssertEqual(at, pass - 0.15, accuracy: 0.06, "position \(at) of a \(pass) s pass")
    }

    /// Flow: a Wait cue's post-wait follows its duration (QLab 5, manual p. 688). The post-wait
    /// field shows the duration, and typing a post-wait sets the duration.
    func testAWaitCuesPostWaitFollowsItsDuration() async {
        vc.setSelection([DurationEditingTests.wait])
        XCTAssertEqual(vc.postWaitField.stringValue, "00:02.000")
        edit(.postWait, "5")
        await assertEventually("the engine's echo") {
            self.kind(DurationEditingTests.wait)?["duration"]?.doubleValue == 5
        }
        XCTAssertEqual(vc.durationField.stringValue, "00:05.000")
        XCTAssertEqual(vc.postWaitField.stringValue, "00:05.000")
        edit(.duration, "1.5")
        await assertEventually("the post-wait follows") { self.vc.postWaitField.stringValue == "00:01.500" }
    }

    func testRefusedDurationRevertsAndWarns() async throws {
        // A Wait cue the store holds and the engine does not: the engine refuses its new duration.
        let ghost = try DurationEditingTests.newCue(
            .wait, id: "00000000-0000-0000-0000-0000000000ee", number: "9", name: "Ghost", ["duration": .double(2)])
        let upsert = try CueListHarness.upsertJSON(ghost, index: 0)
        let frame =
            #"{"type":"model_changed","revision":\#(rig.store.revision + 1),"upserts":[\#(upsert)],"deletes":[]}"#
        XCTAssertEqual(rig.store.receive(try ServerMessage.decode(frame)), .applied)
        vc.setSelection(["00000000-0000-0000-0000-0000000000ee"])
        edit(.duration, "7")
        await assertEventually { self.vc.messageLabel.stringValue.contains("does not exist") }
        XCTAssertEqual(vc.durationField.stringValue, "00:02.000")
    }

    func testShowModeLocksBothFields() async {
        vc.setSelection([DurationEditingTests.wait])
        vc.isLocked = true
        log.reset()
        XCTAssertFalse(vc.durationField.isEnabled)
        edit(.duration, "9")
        vc.setSelection([DurationEditingTests.load])
        XCTAssertFalse(vc.loadTimeField.isEnabled)
        edit(.loadTime, "9")
        await settle()
        XCTAssertEqual(log.sent, 0, "nothing reaches the engine in Show Mode")
        vc.isLocked = false
        XCTAssertTrue(vc.loadTimeField.isEnabled)
        vc.setSelection([DurationEditingTests.wait])
        XCTAssertTrue(vc.durationField.isEnabled)
    }

    /// The Fade tab's duration goes as `duration`; a curve change sent before its answer is built
    /// from a kind that already has the new duration, so it does not put the old one back.
    func testFadeDurationThenCurveBeforeTheAnswerKeepsBoth() async {
        vc.setSelection([CueListHarness.fade])
        let f = vc.fadeSettings
        log.reset()
        // Both go out in this one turn, before either is answered.
        f.durationField.stringValue = "2.5"
        f.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: f.durationField))
        f.curvePopup.selectItem(at: 1)
        _ = f.curvePopup.target?.perform(f.curvePopup.action, with: f.curvePopup)
        await assertEventually { self.log.sent == 2 }
        await assertEventually("nothing left pending") { self.vc.pendingKinds.isEmpty }
        await assertEventually { self.kind(CueListHarness.fade)?["duration"] == .double(2.5) }
        XCTAssertEqual(kind(CueListHarness.fade)?["curve"]?["rising"]?["type"], .string("custom"))
    }

    /// #354: a Duration typed in the cue list while an inspector kind edit is unanswered: the next
    /// inspector kind edit builds on both, so it does not put the old duration back. The engine is
    /// stopped (SIGSTOP) so the edits wait unanswered on its socket, then continued.
    func testCueListDurationEditIsSeenByAnInspectorKindEditInFlight() async throws {
        let engine = try await TestEngine.start()
        defer {
            kill(engine.info.pid, SIGCONT)
            engine.stop()
        }
        rig = try await DurationEditingTests.openRig(on: engine)
        vc = InspectorViewController(store: rig.store)
        window.contentView = vc.view
        await assertEventually("the inspector's first read of where the patches play") { self.vc.patchReading == nil }
        log = CueEditingTests.SendLog(rig)
        vc.setSelection([CueListHarness.fade])
        let editor = CueEditor(store: rig.store, cueList: CueListViewController(store: rig.store))
        editor.trackPending = { [weak self] command, cue in self?.vc.trackPending(command, cue: cue) ?? {} }
        XCTAssertEqual(kill(engine.info.pid, SIGSTOP), 0)
        let f = vc.fadeSettings
        f.curvePopup.selectItem(at: 1)
        _ = f.curvePopup.target?.perform(f.curvePopup.action, with: f.curvePopup)
        await assertEventually { self.log.sent == 1 }
        let typed = Task { await editor.setDuration(of: CueListHarness.fade, text: "7") }
        await assertEventually { self.log.sent == 2 }
        f.curvePopup.selectItem(at: 0)
        _ = f.curvePopup.target?.perform(f.curvePopup.action, with: f.curvePopup)
        await assertEventually { self.log.sent == 3 }
        XCTAssertFalse(vc.pendingKinds.isEmpty, "unanswered while the engine is stopped")
        XCTAssertEqual(kill(engine.info.pid, SIGCONT), 0)
        _ = await typed.value
        await assertEventually("nothing left pending") { self.vc.pendingKinds.isEmpty }
        await assertEventually("the cue-list edit is kept") {
            self.kind(CueListHarness.fade)?["duration"]?.doubleValue == 7
        }
        XCTAssertEqual(
            kind(CueListHarness.fade)?["curve"]?["rising"]?["type"], .string("s_curve"), "the last curve won")
    }
}

/// The cue list's Duration column, edited in place (double-click in the app).
@MainActor
final class CueListDurationTests: XCTestCase {
    typealias H = CueListHarness

    private func harness(nestedWait: Bool = false) async throws -> (H, CueEditor, CueEditingTests.SendLog, NSWindow) {
        let h = try await H(collapsed: !nestedWait, rig: try await DurationEditingTests.openRig(nestedWait: nestedWait))
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1000, height: 600), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = h.vc.view
        let editor = CueEditor(store: h.store, cueList: h.vc)
        let log = CueEditingTests.SendLog(h.rig)
        editor.notify = { log.notices.append($0) }
        h.vc.onEditCell = { id, column, text in _ = await editor.setCell(column, of: id, text: text) }
        return (h, editor, log, window)
    }

    private func endEditing(_ vc: CueListViewController) {
        vc.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: vc.cellEditor))
    }

    /// The Number and Name cells of any cue open over their own cell, with their own label and the
    /// text the inspector shows; a name typed in is checked and sent as the inspector's.
    func testNumberAndNameCellsOpenOverTheirOwnCells() async throws {
        let (h, _, log, window) = try await harness()
        defer { window.orderOut(nil) }
        let row = h.spy.row(forItem: try XCTUnwrap(h.vc.node(H.intro)))
        for (column, text, label) in [
            ("number", "1", "cuelist.numberEditor.label"), ("name", "Intro", "cuelist.nameEditor.label"),
        ] {
            XCTAssertTrue(h.vc.beginCellEdit(H.intro, column: column))
            XCTAssertEqual(h.vc.cellEditor.stringValue, text)
            XCTAssertEqual(h.vc.cellEditor.accessibilityLabel(), loc(label))
            let index = h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
            XCTAssertEqual(h.vc.cellEditor.frame, h.spy.frameOfCell(atColumn: index, row: row))
            h.vc.cancelCellEdit()
        }
        XCTAssertFalse(h.vc.beginCellEdit(H.intro, column: "target"), "a file cue's target is not typed")
        XCTAssertTrue(h.vc.beginCellEdit(H.fade, column: "target"))
        XCTAssertEqual(h.vc.cellEditor.accessibilityLabel(), loc("cuelist.targetEditor.label"))
        XCTAssertEqual(h.vc.cellEditor.accessibilityIdentifier(), AX.cueTargetEditor)
        h.vc.cancelCellEdit()
        XCTAssertEqual(log.sent, 0, "cancelled: nothing sent")
    }

    /// A value typed in the list and committed: the row never shows the old value again. The field
    /// stays over the cell with the typed text until the engine has answered, and when it goes the
    /// cell already holds the new value.
    func testACommittedCellNeverShowsTheOldValueAgain() async throws {
        let (h, _, _, window) = try await harness()
        defer { window.orderOut(nil) }
        func shown(_ column: String, _ id: ModelID) -> String? {
            let row = h.spy.row(forItem: h.vc.node(id))
            let index = h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
            return (h.spy.view(atColumn: index, row: row, makeIfNecessary: true) as? CueCell)?.label.stringValue
        }
        for (column, id, old, typed, new) in [
            ("name", H.intro, "Intro", "Overture", "Overture"), ("number", H.intro, "1", "7", "7"),
            ("duration", DurationEditingTests.wait, "00:02.00", "4", "00:04.00"),
        ] {
            XCTAssertEqual(shown(column, id), old, column)
            XCTAssertTrue(h.vc.beginCellEdit(id, column: column), column)
            h.vc.cellEditor.stringValue = typed
            endEditing(h.vc)
            // Until the cell holds the new value the field covers it, still reading what was typed.
            let left = await eventually {
                if h.vc.cellEditor.superview == nil { return true }
                XCTAssertEqual(h.vc.cellEditor.stringValue, typed, column)
                return false
            }
            XCTAssertTrue(left, "the field leaves the \(column) cell once the engine has answered")
            XCTAssertEqual(shown(column, id), new, "the \(column) cell was already redrawn when the field left")
            XCTAssertNil(h.vc.editingCell)
        }
        // A second edit begun at once takes the field over; the first edit's answer does not close it.
        XCTAssertTrue(h.vc.beginCellEdit(H.intro, column: "name"))
        h.vc.cellEditor.stringValue = "Prelude"
        endEditing(h.vc)
        XCTAssertTrue(h.vc.beginCellEdit(H.intro, column: "number"))
        let renamed = await eventually { shown("name", H.intro) == "Prelude" }
        XCTAssertTrue(renamed)
        XCTAssertTrue(h.vc.cellEditor.superview === h.vc.outlineView, "the open number field stays")
        h.vc.cancelCellEdit()
    }

    func testOnlyWaitAndFadeCellsOpen() async throws {
        let (h, _, _, window) = try await harness()
        defer { window.orderOut(nil) }
        XCTAssertFalse(h.vc.beginCellEdit(H.intro), "an audio cue's duration comes from its file")
        XCTAssertFalse(h.vc.beginCellEdit(DurationEditingTests.load))
        XCTAssertFalse(h.vc.beginCellEdit(H.group))
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        XCTAssertEqual(h.vc.editingCell?.id, DurationEditingTests.wait)
        XCTAssertEqual(h.vc.cellEditor.stringValue, "00:02.00")
        XCTAssertTrue(h.vc.cellEditor.superview === h.vc.outlineView)
        let row = h.spy.row(forItem: h.vc.node(DurationEditingTests.wait))
        let column = h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier("duration"))
        XCTAssertEqual(h.vc.cellEditor.frame, h.spy.frameOfCell(atColumn: column, row: row))
    }

    /// #355: the open field is reported to accessibility beside the list (by the list's scroll view, its
    /// parent), with a localized label; the list's own children (its rows) stay as they are while it is
    /// open and after it closes, by Esc or by a commit.
    func testOpenEditorIsExposedToAccessibility() async throws {
        let (h, _, _, window) = try await harness()
        defer { window.orderOut(nil) }
        let scroll = try XCTUnwrap(h.spy.enclosingScrollView)
        func beside() -> [AnyObject] { (scroll.accessibilityChildren() ?? []).map { $0 as AnyObject } }
        func listed() -> [AnyObject] { (h.spy.accessibilityChildren() ?? []).map { $0 as AnyObject } }
        let alone = beside().count
        let list = listed().count
        XCTAssertGreaterThanOrEqual(h.spy.accessibilityRows()?.count ?? 0, 3, "the rows are reported")
        func assertOpen(_ why: String) throws {
            XCTAssertEqual(beside().count, alone + 1, "\(why): the field is reported beside the list")
            let field = try XCTUnwrap(beside().last as? NSAccessibilityProtocol)
            XCTAssertTrue(field === h.vc.cellEditor.cell, "\(why): the element is the open field's")
            XCTAssertEqual(field.accessibilityRole(), .textField)
            XCTAssertTrue(h.vc.cellEditor.accessibilityParent() as AnyObject === scroll, why)
            XCTAssertEqual(listed().count, list, "\(why): the list's own children are unchanged")
        }
        func assertClosed(_ why: String) {
            XCTAssertEqual(beside().count, alone, "\(why): the field is gone")
            XCTAssertEqual(listed().count, list, "\(why): the rows are still reported")
        }
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        XCTAssertEqual(h.vc.cellEditor.accessibilityLabel(), loc("cuelist.durationEditor.label"))
        try assertOpen("opened")
        h.vc.cancelCellEdit()
        assertClosed("after Esc")
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        try assertOpen("opened again")
        h.vc.cellEditor.stringValue = "4"
        endEditing(h.vc)
        await assertEventually("the committed field leaves its cell") { h.vc.cellEditor.superview == nil }
        assertClosed("after a commit")
    }

    /// #357: collapsing the group above, or resizing the column, moves the field with its cell; a cue
    /// collapsed out of sight closes the edit and sends nothing.
    func testEditorFollowsCollapseExpandAndColumnResize() async throws {
        let (h, _, log, window) = try await harness(nestedWait: true)
        defer { window.orderOut(nil) }
        let column = h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier("duration"))
        func cell(_ id: ModelID) -> NSRect {
            h.spy.frameOfCell(atColumn: column, row: h.spy.row(forItem: h.vc.node(id)))
        }
        // A cue after the group moves up when the group collapses.
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        let before = h.vc.cellEditor.frame
        h.spy.collapseItem(h.vc.node(H.group))
        XCTAssertNotEqual(cell(DurationEditingTests.wait), before)
        XCTAssertEqual(h.vc.cellEditor.frame, cell(DurationEditingTests.wait), "follows the collapse")
        h.spy.expandItem(h.vc.node(H.group))
        XCTAssertEqual(h.vc.cellEditor.frame, cell(DurationEditingTests.wait), "follows the expand")
        // A column resize before the Duration column moves it sideways.
        let name = h.spy.tableColumns[h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier("name"))]
        name.width += 40
        XCTAssertEqual(h.vc.cellEditor.frame, cell(DurationEditingTests.wait), "follows the column resize")
        // A cue inside the group: collapsing the group closes the edit; nothing is sent.
        log.reset()
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.nested))
        h.vc.cellEditor.stringValue = "9"
        h.spy.collapseItem(h.vc.node(H.group))
        XCTAssertNil(h.vc.editingCell?.id)
        XCTAssertNil(h.vc.cellEditor.superview)
        await settle()
        XCTAssertEqual(log.sent, 0)
        XCTAssertEqual(h.store.model?.cue(DurationEditingTests.nested)?.raw["kind"]?["duration"]?.doubleValue, 3)
    }

    func testCommittingSendsTheDurationCommand() async throws {
        let (h, _, log, window) = try await harness()
        defer { window.orderOut(nil) }
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        h.vc.cellEditor.stringValue = "1:15"
        endEditing(h.vc)
        XCTAssertNil(h.vc.editingCell?.id)
        await assertEventually("the engine stored it") {
            h.store.model?.cue(DurationEditingTests.wait)?.raw["kind"]?["duration"]?.doubleValue == 75
        }
        await assertEventually("the cell shows the stored duration") {
            h.cell("duration", DurationEditingTests.wait)?.label.stringValue == "01:15.00"
        }
        await assertEventually("the field has left the cell") { h.vc.cellEditor.superview == nil }
        XCTAssertTrue(log.notices.isEmpty)
    }

    func testBadTextIsRefusedWithAMessageAndNeverSent() async throws {
        let (h, _, log, window) = try await harness()
        defer { window.orderOut(nil) }
        for (text, key) in [("abc", "inspector.invalid.time"), ("1,5", "inspector.invalid.decimalComma")] {
            XCTAssertTrue(h.vc.beginCellEdit(H.fade))
            h.vc.cellEditor.stringValue = text
            endEditing(h.vc)
            await assertEventually { log.notices.last == loc(key) }
        }
        // Unchanged text sends nothing and says nothing.
        XCTAssertTrue(h.vc.beginCellEdit(H.fade))
        endEditing(h.vc)
        await settle()
        XCTAssertEqual(log.notices.count, 2)
        XCTAssertEqual(log.sent, 0)
    }

    func testEscapeCancels() async throws {
        let (h, _, log, window) = try await harness()
        defer { window.orderOut(nil) }
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        h.vc.cellEditor.stringValue = "9"
        let handled = h.vc.control(
            h.vc.cellEditor, textView: NSTextView(), doCommandBy: #selector(NSResponder.cancelOperation(_:)))
        XCTAssertTrue(handled)
        XCTAssertNil(h.vc.editingCell?.id)
        endEditing(h.vc)  // the end of editing that follows sends nothing
        await settle()
        XCTAssertEqual(log.sent, 0)
    }

    func testRefreshesKeepTheTypedTextAndADeletedCueClosesIt() async throws {
        let (h, _, log, window) = try await harness()
        defer { window.orderOut(nil) }
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        h.vc.cellEditor.stringValue = "4"
        // The column refreshes (the Wait runs, its progress shows) and another client adds a cue: the
        // text stays.
        let other = Rig(engine: h.rig.testEngine, workspace: h.rig.client.workspace)
        let connected = await other.connect()
        XCTAssertTrue(connected)
        _ = await other.store.transport(.start(cue: DurationEditingTests.wait))
        try await h.rig.advance(0.5)
        await assertEventually { h.store.cueStates[DurationEditingTests.wait]?.state == .running }
        let memo = try DurationEditingTests.newCue(
            .memo, id: "00000000-0000-0000-0000-000000000050", number: "0", name: "New", [:])
        _ = await other.store.send(command: .addCue(memo, list: TestSnapshots.mainList, parent: nil, index: 0))
        await assertEventually { h.vc.node("00000000-0000-0000-0000-000000000050") != nil }
        XCTAssertEqual(h.vc.cellEditor.stringValue, "4")
        let row = h.spy.row(forItem: h.vc.node(DurationEditingTests.wait))
        let column = h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier("duration"))
        XCTAssertEqual(h.vc.cellEditor.frame, h.spy.frameOfCell(atColumn: column, row: row), "it follows the row")
        // The other client stops and deletes the cue: the edit closes and nothing is sent.
        _ = await other.store.transport(.hardStop(cue: DurationEditingTests.wait))
        try await h.rig.advance(0.05)
        log.reset()
        _ = await other.store.send(command: .removeCue(DurationEditingTests.wait))
        await assertEventually { h.vc.node(DurationEditingTests.wait) == nil }
        XCTAssertNil(h.vc.editingCell?.id)
        XCTAssertNil(h.vc.cellEditor.superview)
        await settle()
        XCTAssertEqual(log.sent, 0)
    }

    func testShowModeDropsTheEditAndRefusesNewOnes() async throws {
        let (h, editor, log, window) = try await harness()
        defer { window.orderOut(nil) }
        XCTAssertTrue(h.vc.beginCellEdit(DurationEditingTests.wait))
        h.vc.cellEditor.stringValue = "9"
        h.vc.isEditLocked = true
        editor.isLocked = { true }
        XCTAssertNil(h.vc.editingCell?.id)
        XCTAssertFalse(h.vc.beginCellEdit(DurationEditingTests.wait))
        await editor.setDuration(of: DurationEditingTests.wait, text: "9")
        await settle()
        XCTAssertEqual(log.sent, 0)
    }

    /// Save, Close and Quit commit what is typed in the Duration cell and wait for the answer.
    func testPendingCellEditIsCommittedBeforeSave() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        defer { wc.window?.close() }  // the refusal's sheet ends with the window
        wc.cueList.view.frame = NSRect(x: 0, y: 0, width: 1000, height: 400)
        XCTAssertTrue(wc.cueList.beginCellEdit(H.fade))
        wc.cueList.cellEditor.stringValue = "12"
        let ok = await wc.commitPendingEdits()
        XCTAssertTrue(ok)
        XCTAssertEqual(
            rig.store.model?.cue(H.fade)?.raw["kind"]?["duration"]?.doubleValue, 12, "answered before it returns")
        XCTAssertNil(wc.cueList.editingCell?.id)
        // A bad one stops the save.
        let log = CueEditingTests.SendLog(rig)
        XCTAssertTrue(wc.cueList.beginCellEdit(H.fade))
        wc.cueList.cellEditor.stringValue = "later"
        let refused = await wc.commitPendingEdits()
        XCTAssertFalse(refused)
        XCTAssertEqual(log.sent, 0)
    }
}
