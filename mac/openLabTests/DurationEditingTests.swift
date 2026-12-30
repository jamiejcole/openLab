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
        // A Group reads its length there, the Load cue zero.
        for (id, shown) in [(DurationEditingTests.load, "00:00.000"), (CueListHarness.group, "00:02.000")] {
            vc.setSelection([id])
            XCTAssertFalse(vc.durationField.isEnabled, "\(id)")
            XCTAssertEqual(vc.durationField.stringValue, shown, "\(id): off, as the list reads it")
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

/// The length of a group in the cue list and the Basics tab, and a playlist child's time to the next one as its
/// Post-Wait (as QLab 5.6.5 draws them), in the app on the real engine.
@MainActor
final class GroupLengthFlowTests: XCTestCase {
    /// The cues of `mac/TestShows/GroupLengths` (tones A 10 s, B 5 s, C 5 s): a start first, an enter, a
    /// timeline, a playlist and a random group of A and B, an empty group, a playlist of A, B and C, and a
    /// timeline of one 1 s wait.
    private static func id(_ n: Int) -> ModelID { ModelID(String(format: "00001055-0000-4000-8000-%012d", n)) }
    private let startFirst = id(10)
    private let enter = id(20)
    private let timeline = id(30)
    private let playlist = id(40)
    private let random = id(50)
    private let empty = id(60)
    private let three = id(70)
    private let (interval, hold) = (id(80), id(81))
    private let (a, b, c) = (id(71), id(72), id(73))

    private var rig: Rig!
    private var wc: WorkspaceWindowController!
    private var store: WorkspaceStore { rig.store }
    private var list: ModelID { shownList(of: wc) }
    private var folder: URL!

    override func setUp() async throws {
        rig = try await Rig.open("GroupLengths") { folder in
            self.folder = folder
            for (name, seconds) in [("a", 10.0), ("b", 5), ("c", 5)] {
                try writeTestMedia(folder.appendingPathComponent("media/\(name).wav"), seconds: seconds)
            }
        }
        wc = WorkspaceWindowController(store: rig.store)
        wc.presentSheet = { _ in }
        wc.window?.setContentSize(NSSize(width: 1200, height: 800))
        await assertEventually("the show is up and its files are read") {
            self.wc.cueList.listID != nil && self.store.shownTimes[self.three]?.length == 20
        }
        expandAll()
    }

    override func tearDown() async throws {
        wc?.window?.close()
        rig?.client.stop()
        (wc, rig) = (nil, nil)
    }

    // MARK: Using the app

    private var outline: NSOutlineView { wc.cueList.outlineView }

    private func expandAll() {
        for root in wc.cueList.roots { outline.expandItem(root, expandChildren: true) }
    }

    private func cell(_ id: ModelID, _ column: String = "duration") -> CueCell? {
        guard let node = wc.cueList.node(id) else { return nil }
        let row = outline.row(forItem: node)
        let at = outline.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        guard row >= 0, at >= 0 else { return nil }
        return outline.view(atColumn: at, row: row, makeIfNecessary: true) as? CueCell
    }

    private func text(_ id: ModelID, _ column: String = "duration") -> String? { cell(id, column)?.label.stringValue }
    private func post(_ id: ModelID) -> String? { text(id, "postWait") }

    private func bar(_ id: ModelID, _ column: String = "duration") -> (fraction: Double, colour: NSColor)? {
        // Only a bar that is in the cell is drawn.
        cell(id, column).flatMap { $0.progress.superview === $0 ? $0.progress.progress : nil }
    }

    /// The seconds a cell reads, NaN for none, so a comparison with it fails.
    private func seconds(_ id: ModelID, _ column: String = "duration") -> Double {
        text(id, column).flatMap(CueTime.parse) ?? .nan
    }

    private func shows(
        _ expected: [ModelID: String], _ column: String = "duration", _ what: String = "", line: UInt = #line
    ) async {
        let read = { expected.keys.reduce(into: [ModelID: String]()) { $0[$1] = self.text($1, column) } }
        _ = await eventually { read() == expected }
        XCTAssertEqual(read(), expected, what, line: line)
    }

    private func send(_ commands: Command..., line: UInt = #line) async throws {
        let command = try XCTUnwrap(Command.transaction(commands), line: line)
        guard case .success = await store.send(command: command) else { return XCTFail("\(command)", line: line) }
    }

    private func set(_ id: ModelID, _ property: CueProperty, line: UInt = #line) async throws {
        try await send(.setProperty(id, property), line: line)
    }

    private func crossfade(_ group: ModelID, on: Bool = true, seconds: Double = 3) async throws {
        var fade = PlaylistCrossfade()
        fade.on = on
        fade.duration = seconds
        try await set(group, .crossfade(fade))
    }

    private func add(
        _ kind: NewCueKind, _ n: Int, to group: ModelID, at index: Int, _ fields: [String: JSONValue] = [:]
    ) async throws -> ModelID {
        let id = Self.id(n)
        let cue = try DurationEditingTests.newCue(kind, id: id, number: "x\(n)", name: "added \(n)", fields)
        try await send(.addCue(cue, list: list, parent: group, index: index))
        await assertEventually { self.wc.cueList.node(id) != nil }
        expandAll()
        return id
    }

    /// Moves the device time on until `condition` holds: for what the engine says only as it runs on.
    private func advanceUntil(_ what: String, line: UInt = #line, _ condition: () -> Bool) async {
        await assertEventually(what, line: line) {
            try? await self.rig.advance(0.1)
            return condition()
        }
    }

    private func transport(_ action: TransportAction, line: UInt = #line) async {
        guard case .success = await store.transport(action) else { return XCTFail("\(action)", line: line) }
    }

    private func countDown(_ column: String) throws {
        let header = try XCTUnwrap(outline.tableColumns.first { $0.identifier.rawValue == column })
        wc.cueList.outlineView(outline, didClick: header)
    }

    private func running(_ id: ModelID) -> Bool { store.cueStates[id]?.state == .running }

    // MARK: Flows

    /// Flows `group_modes_show_their_length` and `crossfade_and_loop_shorten_the_length`.
    func testGroupModesShowTheirLengthAndCrossfadeAndLoopShortenIt() async throws {
        let blank = [startFirst: "", enter: "", random: ""]
        await shows(blank.merging([timeline: "00:10.00", playlist: "00:15.00", empty: "00:00.00"]) { $1 })
        // A's pre-wait counts; post-waits, continue modes and the group's own pre-wait do not.
        for first in [11, 21, 31, 41, 51] { try await set(Self.id(first), .preWait(3)) }
        try await set(Self.id(31), .postWait(4))
        try await set(Self.id(41), .continueMode("auto_continue"))
        try await set(timeline, .preWait(2))
        try await set(playlist, .preWait(2))
        await shows(blank.merging([timeline: "00:13.00", playlist: "00:18.00", empty: "00:00.00"]) { $1 })

        await shows([three: "00:20.00"])
        try await crossfade(three)
        await shows([three: "00:14.00"], "duration", "crossfading")
        try await set(three, .groupMode(type: "playlist", loop: true, shuffle: false))
        await shows([three: "00:11.00"], "duration", "looping")
        try await set(three, .groupMode(type: "playlist", loop: true, shuffle: true))
        try await set(three, .preWait(1))  // a change to see the list by
        await shows([three: "00:11.00"], "duration", "shuffled")
        try await send(.removeCue(b), .removeCue(c))
        try await set(three, .groupMode(type: "playlist", loop: false, shuffle: false))
        await shows([three: "00:10.00"], "duration", "one child")
    }

    /// Flows `what_counts_in_a_groups_length` and `an_unknown_or_endless_child`.
    func testWhatCountsInAGroupsLengthAndAnUnknownOrEndlessChild() async throws {
        try await set(Self.id(32), .armed(false))
        try await set(Self.id(42), .armed(false))
        await shows([timeline: "00:10.00", playlist: "00:10.00"], "duration", "a playlist drops a disarmed child")
        _ = try await add(.memo, 90, to: playlist, at: 2)
        try await set(Self.id(90), .preWait(2))
        let added = try await add(.wait, 91, to: playlist, at: 3, ["duration": .double(4)])
        await shows([playlist: "00:16.00", added: "00:04.00"], "duration", "a memo's pre-wait and a wait")
        // An inner group counts its own length, in the group above too.
        try await send(.reparentCue(playlist, list: list, parent: timeline, index: 0))
        await shows([timeline: "00:16.00", playlist: "00:16.00"], "duration", "a group inside")
        // A random group has no length: a playlist holding one reads zero, a timeline ignores it.
        try await send(.reparentCue(random, list: list, parent: playlist, index: 0))
        await shows([playlist: "00:00.00", timeline: "00:10.00"], "duration", "an unknown child")
        XCTAssertEqual(text(random), "")
        try await send(.reparentCue(startFirst, list: list, parent: three, index: 3))
        await shows([three: "00:00.00", startFirst: ""], "duration", "a start first group inside a playlist")
        // A timeline counts one pass of an endless loop.
        try await set(Self.id(31), .kindFields(["last_slice_play_count": .int(0)]))
        await shows([timeline: "00:10.00"], "duration", "an endless loop")
        // On the empty timeline: an audio trimmed and repeated, a Fade, then a Mic and a still
        // without duration, which a timeline ignores and a playlist cannot add up.
        try await send(.reparentCue(b, list: list, parent: empty, index: 0))
        expandAll()
        try await set(b, .kindFields(["start_time": .double(2), "last_slice_play_count": .int(2)]))
        await shows([empty: "00:06.00"], "duration", "trimmed and repeated")
        let levels = JSONValue.object([
            "master_db": .double(-6), "output_db": .array([]), "crosspoints": .array([]), "gangs": .array([]),
            "input_db": .array([]),
        ])
        _ = try await add(
            .fade, 96, to: empty, at: 1, ["duration": .double(7), "target": .string(b.raw), "levels": levels])
        await shows([empty: "00:07.00"], "duration", "a fade")
        try await send(.addInputPatch(InputPatchDevice.system.newPatchJSON(among: []).1, index: 0))
        let stage = ModelID(UUID().uuidString.lowercased())
        try await send(.addStage(id: stage, name: "Stage", width: 640, height: 360, index: 0))
        try writeTestMedia(folder.appendingPathComponent("media/still.png"), seconds: 0)
        let mic = try await add(.mic, 97, to: empty, at: 2)
        let still = try await add(
            .video, 98, to: empty, at: 3, ["media": .string("media/still.png"), "stage": .string(stage.raw)])
        await shows([empty: "00:07.00"], "duration", "ignored by a timeline")
        try await set(empty, .groupMode(type: "playlist", loop: false, shuffle: false))
        await shows([empty: "00:00.00"], "duration", "unknown")
        try await send(.removeCue(mic), .removeCue(still))
        await shows([empty: "00:13.00"], "duration", "known again")
    }

    /// Flow `the_length_follows_edits_undo_and_late_files`.
    func testTheLengthFollowsEditsUndoAndLateFiles() async throws {
        // The group above: the empty timeline, so it reads what the group inside it does.
        try await send(.reparentCue(three, list: list, parent: empty, index: 0))
        expandAll()
        let outer = empty
        func step(_ what: String, _ length: String, line: UInt = #line, _ edit: () async throws -> Void) async throws {
            let before = [three: text(three) ?? "", outer: text(outer) ?? ""]
            try await edit()
            await shows([three: length, outer: length], "duration", what, line: line)
            _ = await store.undo()
            await shows(before, "duration", "\(what): undo", line: line)
            _ = await store.redo()
            await shows([three: length, outer: length], "duration", "\(what): redo", line: line)
        }
        await shows([three: "00:20.00", outer: "00:20.00"])
        try await step("a pre-wait", "00:22.00") { try await self.set(self.b, .preWait(2)) }
        try await step("a trim", "00:19.00") { try await self.set(self.a, .kindFields(["start_time": .double(3)])) }
        try await step("a rate", "00:15.50") { try await self.set(self.a, .kindFields(["rate": .double(2)])) }
        try await step("a crossfade", "00:09.50") { try await self.crossfade(self.three) }
        try await step("the crossfade time", "00:11.50") { try await self.crossfade(self.three, seconds: 2) }
        try await step("the mode", "00:07.00") {
            try await self.set(self.three, .groupMode(type: "timeline", loop: false, shuffle: false))
        }
        // Moved out of both, B is gone from each at once.
        try await send(.reparentCue(b, list: list, parent: nil, index: 0))
        await shows([three: "00:05.00", outer: "00:05.00"], "duration", "a child moved out")

        // A file that goes missing takes its length with it, and gives it back when it returns.
        try await set(three, .groupMode(type: "playlist", loop: false, shuffle: false))
        try await crossfade(three, on: false)
        await shows([three: "00:08.50", outer: "00:08.50"])
        let file = folder.appendingPathComponent("media/c.wav")
        let away = folder.appendingPathComponent("media/c.wav.away")
        try FileManager.default.moveItem(at: file, to: away)
        await advanceUntil("the watch reports it gone") { self.store.problems[self.c] != nil }
        await shows([three: "00:03.50", outer: "00:03.50"], "duration", "a missing file")
        try FileManager.default.moveItem(at: away, to: file)
        await advanceUntil("and back") { self.store.problems[self.c] == nil }
        await shows([three: "00:08.50", outer: "00:08.50"], "duration", "and one read late")
    }

    /// Flow `a_running_group_counts_with_a_bar`.
    func testARunningGroupCountsWithABar() async throws {
        try await crossfade(three)
        for (group, length) in [(timeline, 10.0), (three, 14.0)] {
            let at = CueTime.format(length)
            await shows([group: at])
            XCTAssertNil(bar(group))
            await transport(.start(cue: group))
            try await rig.advance(3)
            await assertEventually("counting up") { abs(self.seconds(group) - 3) < 0.2 }
            XCTAssertEqual(try XCTUnwrap(bar(group)).fraction, 3 / length, accuracy: 0.02)
            XCTAssertEqual(bar(group)?.colour, .systemGreen)

            await transport(.pause(cue: group))
            await assertEventually("held") { self.bar(group)?.colour == MarkColour.caution }
            try await rig.advance(0.2)
            let held = text(group)
            try await rig.advance(1)
            XCTAssertEqual(text(group), held)
            await transport(.resume(cue: group))
            await assertEventually("green again") { self.bar(group)?.colour == .systemGreen }
            try await rig.advance(1)
            await assertEventually { abs(self.seconds(group) - 4) < 0.2 }

            await transport(.stopAll)
            await advanceUntil("at rest") { self.text(group) == at && self.bar(group) == nil }
        }
        // Next by hand: the length stays and the count goes on.
        await transport(.start(cue: three))
        try await rig.advance(2)
        await transport(.playlistNext(cue: three))
        try await rig.advance(1)
        await assertEventually { abs(self.seconds(three) - 3) < 0.2 }
        XCTAssertEqual(try XCTUnwrap(bar(three)).fraction, 3 / 14, accuracy: 0.02, "of the same length")
        // An edit while it runs changes the length, and so the bar, at once.
        try await set(c, .preWait(6))
        await advanceUntil("the new bar") { abs((self.bar(self.three)?.fraction ?? 1) - 3 / 20) < 0.02 }
        XCTAssertEqual(seconds(three), 3, accuracy: 0.2)
        await transport(.stopAll)
        await advanceUntil("at rest") { self.text(self.three) == "00:20.00" && self.bar(self.three) == nil }
        // Loaded to a time: the point, yellow.
        await transport(.load(cue: timeline, at: 5))
        await advanceUntil("loaded") { self.text(self.timeline) == "00:05.00" }
        XCTAssertEqual(try XCTUnwrap(bar(timeline)).fraction, 0.5, accuracy: 0.001)
        XCTAssertEqual(bar(timeline)?.colour, MarkColour.caution)
        await transport(.stopAll)
        await advanceUntil("at rest") { self.text(self.timeline) == "00:10.00" }
        await transport(.start(cue: timeline))
        try await rig.advance(11)
        await assertEventually { !self.running(self.timeline) && self.bar(self.timeline) == nil }
        XCTAssertEqual(text(timeline), "00:10.00")
    }

    /// Flow `past_its_length_or_without_one`.
    func testPastItsLengthOrWithoutOne() async throws {
        try await set(playlist, .groupMode(type: "playlist", loop: true, shuffle: false))
        try await set(Self.id(32), .kindFields(["last_slice_play_count": .int(0)]))
        await shows([playlist: "00:15.00", timeline: "00:10.00"])
        try await send(.reparentCue(random, list: list, parent: three, index: 3))
        expandAll()
        await shows([three: "00:00.00"])
        for group in [playlist, timeline, three, startFirst, enter, random] { await transport(.start(cue: group)) }
        try await rig.advance(4)
        await assertEventually { abs(self.seconds(self.playlist) - 4) < 0.2 }
        XCTAssertEqual(text(three), "00:00.00", "unknown, throughout")
        XCTAssertNil(bar(three))
        for group in [startFirst, enter, random] {
            XCTAssertEqual(text(group), "", "no length, running or not")
            XCTAssertNil(bar(group))
        }
        await assertEventually("its running child counts") { abs(self.seconds(Self.id(11)) - 4) < 0.2 }
        try await rig.advance(13)
        await assertEventually("past the length") { self.bar(self.playlist) == nil && self.bar(self.timeline) == nil }
        XCTAssertTrue(running(playlist) && running(timeline), "still marked running")
        XCTAssertEqual([text(playlist), text(timeline)], ["00:15.00", "00:10.00"])
        try await rig.advance(1)
        XCTAssertEqual([text(playlist), text(timeline), text(three)], ["00:15.00", "00:10.00", "00:00.00"])
    }

    /// The times each Active Cues row draws, by its cue.
    private func activeTimes(_ id: ModelID) -> String? {
        guard let row = wc.sidebar.activeCues.firstIndex(of: id) else { return nil }
        let cell = wc.sidebar.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell
        return cell?.times.stringValue
    }

    func testActiveCuesShowsAGroupsTimeAsQLabDoes() async throws {
        try await set(playlist, .groupMode(type: "playlist", loop: true, shuffle: false))
        wc.setVisible(.sidebar, true)
        wc.sidebar.tabs.selectedSegment = 1
        wc.sidebar.tabs.performClick(nil)
        // Within its length a group counts it, gone and left.
        await transport(.start(cue: playlist))
        try await rig.advance(2)
        await assertEventually("counting") {
            self.activeTimes(self.playlist)?.contains("  -00:1") == true
                && self.activeTimes(self.playlist)?.hasPrefix("00:00.00") == false
        }
        // Past it, it stands at zero with all of it ahead.
        try await rig.advance(15)
        await assertEventually("past the length") { self.bar(self.playlist) == nil }
        await assertEventually { self.activeTimes(self.playlist) == "00:00.00  -00:15.00" }
        await transport(.stopAll)
        await assertEventually { !self.running(self.playlist) }
        // So does a timeline that only a disarmed child makes that long, from the start.
        try await set(Self.id(31), .armed(false))
        await transport(.start(cue: timeline))
        try await rig.advance(1)
        await assertEventually("a child counts") { self.seconds(Self.id(32)) >= 0.9 }
        await assertEventually { self.activeTimes(self.timeline) == "00:00.00  -00:10.00" }
        XCTAssertEqual(text(timeline), "00:10.00")
        XCTAssertNil(bar(timeline))
        await transport(.stopAll)
        await assertEventually { !self.running(self.timeline) }
        // A start-first group has no length: its row has no times.
        await transport(.start(cue: startFirst))
        try await rig.advance(1)
        await assertEventually("its child counts") { self.activeTimes(Self.id(11))?.contains("-") == true }
        XCTAssertEqual(activeTimes(startFirst), "")
    }

    /// Flow `a_group_counts_down`.
    func testAGroupCountsDown() async throws {
        try await set(playlist, .groupMode(type: "playlist", loop: true, shuffle: false))
        try countDown("duration")
        await shows([timeline: "00:10.00", playlist: "00:15.00", empty: "00:00.00", random: ""])
        await transport(.start(cue: playlist))
        await transport(.start(cue: random))
        try await rig.advance(3)
        await assertEventually("the time left") { abs(self.seconds(self.playlist) - 12) < 0.2 }
        XCTAssertEqual(try XCTUnwrap(bar(playlist)).fraction, 0.2, accuracy: 0.02, "the same bar")
        XCTAssertEqual(text(random), "")
        await transport(.pause(cue: playlist))
        await assertEventually { self.bar(self.playlist)?.colour == MarkColour.caution }
        XCTAssertEqual(seconds(playlist), 12, accuracy: 0.2)
        await transport(.resume(cue: playlist))
        try await rig.advance(13)
        await assertEventually("past the length") { self.bar(self.playlist) == nil }
        XCTAssertEqual(text(playlist), "00:15.00")
        try countDown("duration")
        await transport(.stopAll)
        await transport(.start(cue: playlist))
        try await rig.advance(3)
        await assertEventually("up again") { abs(self.seconds(self.playlist) - 3) < 0.2 }
    }

    /// Flow `playlist_children_show_the_time_to_the_next`.
    func testPlaylistChildrenShowTheTimeToTheNext() async throws {
        await shows([a: "00:10.00", b: "00:05.00", c: "00:00.00"], "postWait")
        try await set(a, .postWait(8))
        try await crossfade(three)
        await shows([a: "00:07.00", b: "00:02.00", c: "00:00.00"], "postWait", "crossfading")
        try await set(three, .groupMode(type: "playlist", loop: true, shuffle: false))
        await shows([c: "00:02.00"], "postWait", "looping")

        // Neither the cell nor the inspector's box can be typed in.
        let node = try XCTUnwrap(wc.cueList.node(a))
        wc.cueList.selectAsUser([a])
        wc.cueList.doubleClick(
            row: outline.row(forItem: node),
            column: outline.column(withIdentifier: NSUserInterfaceItemIdentifier("postWait")))
        await settle()
        XCTAssertNil(wc.cueList.editingCell)
        XCTAssertTrue(wc.window?.makeFirstResponder(outline) == true)
        XCTAssertTrue(wc.cueList.beginEditFromKey("postWait"), "the key is taken")
        XCTAssertNil(wc.cueList.editingCell)
        await assertEventually { self.wc.inspector.shownIDs == [self.a] }
        XCTAssertFalse(wc.inspector.postWaitField.isEnabled)
        XCTAssertEqual(wc.inspector.postWaitField.stringValue, "00:07.000")
        XCTAssertTrue(wc.inspector.continuePopup.isEnabled)
        // Read out as drawn.
        let spoken = wc.cueList.spokenRow(node)
        XCTAssertTrue(spoken.contains(String(format: loc("spoken.postWait"), SpokenCue.time(7))), spoken)

        // Several together: the box types into the ones that can, the child's own stays.
        wc.cueList.selectAsUser([a, Self.id(31)])
        await assertEventually { self.wc.inspector.shownIDs.count == 2 }
        let box = wc.inspector.postWaitField
        XCTAssertTrue(box.isEnabled)
        XCTAssertEqual(box.placeholderString, loc("inspector.mixed"))
        XCTAssertTrue(box.window?.makeFirstResponder(box) == true)
        let typing = try XCTUnwrap(box.currentEditor() as? NSTextView)
        typing.insertText("6", replacementRange: NSRange(location: 0, length: box.stringValue.utf16.count))
        typing.doCommand(by: #selector(NSResponder.insertNewline(_:)))
        await assertEventually { self.store.model?.cue(Self.id(31))?.postWait == 6 }
        XCTAssertEqual(store.model?.cue(a)?.postWait, 8)

        // Out of the playlist its own value is back, and can be typed.
        try await send(.reparentCue(a, list: list, parent: nil, index: 0))
        await shows([a: "00:08.00"], "postWait", "moved out")
        XCTAssertTrue(wc.cueList.beginCellEdit(a, column: "postWait"))
        // Moved back while it is being typed in, the cell is only shown again.
        try await send(.reparentCue(a, list: list, parent: three, index: 0))
        await assertEventually { self.wc.cueList.editingCell == nil }
        await shows([a: "00:07.00"], "postWait")
    }

    /// Flow `the_time_to_the_join_counts`.
    func testTheTimeToTheJoinCounts() async throws {
        try await crossfade(three)
        await shows([a: "00:07.00", b: "00:02.00"], "postWait")
        await transport(.start(cue: three))
        try await rig.advance(3)
        await assertEventually { abs(self.seconds(self.a, "postWait") - 3) < 0.2 }
        XCTAssertEqual(try XCTUnwrap(bar(a, "postWait")).fraction, 3 / 7, accuracy: 0.02)
        XCTAssertEqual(bar(a, "postWait")?.colour, .systemGreen)
        XCTAssertNil(bar(b, "postWait"))
        await transport(.pause(cue: three))
        await assertEventually { self.bar(self.a, "postWait")?.colour == MarkColour.caution }
        try await rig.advance(1)
        XCTAssertEqual(seconds(a, "postWait"), 3, accuracy: 0.2, "held")
        try countDown("postWait")
        XCTAssertEqual(seconds(a, "postWait"), 4, accuracy: 0.2, "the time left")
        XCTAssertEqual(post(b), "00:02.00")
        try countDown("postWait")
        await transport(.resume(cue: three))
        try await rig.advance(5)
        await assertEventually("after the join") {
            self.post(self.a) == "00:07.00" && self.bar(self.a, "postWait") == nil
        }
        XCTAssertTrue(running(a), "still fading out")
        await assertEventually("B counts its own") { self.bar(self.b, "postWait") != nil }
        XCTAssertEqual(seconds(b, "postWait"), 1, accuracy: 0.2)

        // Next by hand: the old child's cell rests, the new one's counts.
        await transport(.stopAll)
        await transport(.start(cue: three))
        try await rig.advance(2)
        await transport(.playlistNext(cue: three))
        try await rig.advance(1)
        await assertEventually { self.bar(self.b, "postWait") != nil && self.bar(self.a, "postWait") == nil }
        XCTAssertEqual(post(a), "00:07.00")
        XCTAssertEqual(seconds(b, "postWait"), 1, accuracy: 0.2)

        // Loaded past the join: the value, no bar.
        await transport(.stopAll)
        await advanceUntil("stopped") { self.store.progress.isEmpty }
        await transport(.load(cue: a, at: 8))
        await advanceUntil("loaded") { self.text(self.a) == "00:08.00" }
        XCTAssertEqual(post(a), "00:07.00")
        XCTAssertNil(bar(a, "postWait"))
        // Short of it, the cell stands at the point, yellow.
        await transport(.load(cue: a, at: 3))
        await advanceUntil("loaded there") { self.post(self.a) == "00:03.00" }
        XCTAssertEqual(try XCTUnwrap(bar(a, "postWait")).fraction, 3 / 7, accuracy: 0.001)
        XCTAssertEqual(bar(a, "postWait")?.colour, MarkColour.caution)
    }

    /// Flow `group_lengths_in_show_mode_a_narrow_window_and_the_inspector`.
    func testGroupLengthsInShowModeANarrowWindowAndTheInspector() async throws {
        let window = try XCTUnwrap(wc.window)
        let column = try XCTUnwrap(outline.tableColumns.first { $0.identifier.rawValue == "duration" })
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        window.layoutIfNeeded()
        try await set(hold, .duration(3700))
        await shows([interval: "1:01:40.00"], "duration", "over an hour")
        window.layoutIfNeeded()
        outline.scrollRowToVisible(outline.row(forItem: wc.cueList.node(interval)))
        let label = try XCTUnwrap(cell(interval)?.label)
        cell(interval)?.layoutSubtreeIfNeeded()
        XCTAssertGreaterThanOrEqual(label.frame.width, label.intrinsicContentSize.width - 0.5, "not cut")
        XCTAssertGreaterThanOrEqual(column.width, wc.cueList.widestTimeWidth())

        await transport(.start(cue: three))
        try await rig.advance(5)
        await assertEventually { abs(self.seconds(self.three) - 5) < 0.2 }
        func drawn(_ when: String, line: UInt = #line) throws {
            XCTAssertEqual(seconds(three), 5, accuracy: 0.2, when, line: line)
            XCTAssertEqual(try XCTUnwrap(bar(three), when, line: line).fraction, 0.25, accuracy: 0.02, line: line)
            XCTAssertEqual(text(playlist), "00:15.00", when, line: line)
        }
        try drawn("the least window")
        let group = try XCTUnwrap(wc.cueList.node(three))
        outline.collapseItem(group)
        try drawn("collapsed")
        outline.expandItem(group)
        try drawn("expanded")
        outline.scrollRowToVisible(outline.numberOfRows - 1)
        outline.scrollRowToVisible(0)
        try drawn("scrolled away and back")
        guard case .success = await store.setShowMode(true).value else { return XCTFail("show mode") }
        await assertEventually { self.store.showMode }
        try drawn("Show Mode")
        guard case .success = await store.setShowMode(false).value else { return XCTFail("edit mode") }
        await assertEventually { !self.store.showMode }

        // The Basics tab: greyed, in milliseconds, the length at rest and while running.
        window.setContentSize(NSSize(width: 1200, height: 800))
        let inspector = wc.inspector
        func box(_ cues: [ModelID]) async -> NSTextField {
            wc.cueList.selectAsUser(cues)
            await assertEventually { inspector.shownIDs == cues }
            XCTAssertFalse(inspector.durationField.isEnabled)
            return inspector.durationField
        }
        var field = await box([three])
        XCTAssertEqual(field.stringValue, "00:20.000", "the length, not the count")
        try await set(c, .preWait(1.5))
        await assertEventually { field.stringValue == "00:21.500" }
        field = await box([startFirst])
        XCTAssertEqual(field.stringValue, "")
        field = await box([timeline, playlist])
        XCTAssertEqual(field.stringValue, "")
        XCTAssertEqual(field.placeholderString, loc("inspector.mixed"))
        field = await box([startFirst, random])
        XCTAssertEqual(field.stringValue, "")
        XCTAssertNil(field.placeholderString)

        // Boxes that are off say that their cues differ: a playlist's children, and a group with an
        // Audio cue; a value they share is shown.
        outline.expandItem(group)
        field = await box([a, b])
        XCTAssertEqual(field.placeholderString, loc("inspector.mixed"), "two children's durations")
        XCTAssertEqual(inspector.postWaitField.placeholderString, loc("inspector.mixed"), "their post-waits")
        field = await box([b, c])
        XCTAssertEqual(field.stringValue, "00:05.000")
        field = await box([playlist, a])
        XCTAssertEqual(field.placeholderString, loc("inspector.mixed"), "a group and an Audio cue")

        // Every box of the column holds 99:59:59.999 whole; a day is the longest time a cue takes.
        let most = 86_400.0
        try await set(a, .preWait(most))
        try await set(hold, .duration(most))
        wc.cueList.selectAsUser([a])
        await assertEventually { inspector.shownIDs == [self.a] }
        await assertEventually { inspector.preWaitField.stringValue == "24:00:00.000" }
        func whole(_ when: String, line: UInt = #line) {
            inspector.view.window?.layoutIfNeeded()
            let column = [
                inspector.numberField, inspector.durationField, inspector.preWaitField, inspector.postWaitField,
            ]
            let longest = NSTextField(string: "99:59:59.999")
            longest.font = inspector.preWaitField.font
            let needed = longest.cell?.cellSize.width ?? .infinity
            for box in column {
                XCTAssertGreaterThanOrEqual(box.frame.width, needed, when, line: line)
                XCTAssertEqual(box.frame.width, column[0].frame.width, when, line: line)
            }
        }
        whole("docked")
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        whole("the least window")
        window.setContentSize(NSSize(width: 1200, height: 800))
        try await set(a, .preWait(0))

        wc.popOutInspector(present: false)
        _ = await box([three])
        XCTAssertEqual(inspector.durationField.stringValue, "00:21.500")
        wc.popInInspector()
    }

    /// The app forgets a cue's shown times with the cue, and all of them with its engine.
    func testShownTimesGoWithTheirCueAndTheirEngine() async throws {
        XCTAssertEqual(store.shownTimes[c]?.postWait, 0)
        try await send(.removeCue(c))
        await assertEventually { self.store.shownTimes[self.c] == nil }
        store.clearRuntime()
        XCTAssertTrue(store.shownTimes.isEmpty)
        await assertEventually { self.text(self.three) == "" && self.post(self.a) == "00:00.00" }
    }
}
