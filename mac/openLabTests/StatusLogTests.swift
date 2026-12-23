// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// The footer's device alarm and DX-02 (the log window).
@MainActor
final class StatusLogTests: XCTestCase {
    private func status(_ fixture: String) throws -> SystemStatus {
        guard case .status(let s) = try ServerMessage.decode(try Fixtures.text("server", fixture)) else {
            throw XCTSkip("\(fixture) is not a status message")
        }
        return s
    }

    private func healthy() throws -> SystemStatus {
        try JSONDecoder().decode(
            SystemStatus.self,
            from: Data(
                #"""
                {"cpu_percent":8.2,"engine_load":0.1,"xruns":0,
                 "disk":{"streams":2,"underrun_frames":0,"healthy":true},
                 "device":{"name":"Built-in","state":"ok","sample_rate":48000,"block_frames":256,"channels":2,"latency_ms":9.0},
                 "log_dropped":0,"network_output_disabled":false}
                """#.utf8))
    }

    // MARK: Device alarm

    private func outputs(_ json: String) throws -> SystemStatus {
        var base = try JSONValue.parse(Fixtures.text("server", "status"))?["status"] ?? .null
        base.set("xruns", .int(0))
        let extra = try XCTUnwrap(JSONValue.parse(json))
        base.set("outputs", extra)
        return try JSONDecoder().decode(SystemStatus.self, from: Data(try base.text().utf8))
    }

    func testOnlyALostOrFailedDeviceIsAnAlarm() throws {
        XCTAssertNil(FooterBar.alarmText(nil))
        XCTAssertNil(FooterBar.alarmText(try healthy()), "all well: nothing about the audio")
        // Dropouts, a slow disk and a high engine load have no footer word any more.
        XCTAssertNil(FooterBar.alarmText(try status("status")))
        var json = try JSONValue.parse(Fixtures.text("server", "status"))?["status"] ?? .null
        json.set("xruns", .int(9))
        json.set("engine_load", .double(0.95))
        json["disk"]?.set("healthy", .bool(false))
        json["device"]?.set("state", .string("sleeping"))
        XCTAssertNil(FooterBar.alarmText(try JSONDecoder().decode(SystemStatus.self, from: Data(try json.text().utf8))))
        XCTAssertEqual(
            FooterBar.alarmText(try status("status_device_lost")),
            loc("footer.alarm") + " " + loc("footer.alarm.deviceLost"))
        json["device"]?.set("state", .string("failed"))
        XCTAssertEqual(
            FooterBar.alarmText(try JSONDecoder().decode(SystemStatus.self, from: Data(try json.text().utf8))),
            loc("footer.alarm") + " " + loc("footer.alarm.deviceFailed"))
    }

    func testASecondaryDeviceThatIsLostOrFailedIsNamed() throws {
        func output(_ state: String) throws -> SystemStatus {
            try outputs(
                #"[{"name":"Interface","state":"\#(state)","primary":false,"sample_rate":48000,"channels":2}]"#)
        }
        XCTAssertEqual(
            FooterBar.alarmText(try output("lost")),
            loc("footer.alarm") + " " + String(format: loc("footer.alarm.outputLost"), "Interface"))
        XCTAssertEqual(
            FooterBar.alarmText(try output("failed")),
            loc("footer.alarm") + " " + String(format: loc("footer.alarm.outputFailed"), "Interface"))
        XCTAssertNil(FooterBar.alarmText(try output("up")))
    }

    func testLogSeqIsDecodedAndDefaultsToZeroWhenAbsent() throws {
        XCTAssertEqual(try status("status").logSeq, 42)
        // `healthy()` is a status from before the field.
        XCTAssertEqual(try healthy().logSeq, 0)
    }

    private func send(_ store: WorkspaceStore, xruns: Int) throws {
        var json = try Fixtures.json("server", "status")
        json["status"]?.set("xruns", .int(Int64(xruns)))
        store.receive(try ServerMessage.decode(try json.text()))
    }

    /// Applies a frame as the client applies one from the engine (one the real engine cannot be
    /// made to send on cue: a status with given counts, a `log_entry` past a lost push).
    private func push(_ store: WorkspaceStore, _ json: String) {
        guard let message = try? ServerMessage.decode(json) else { return XCTFail("does not decode: \(json)") }
        _ = store.engineClient(store.client, didReceive: message)
    }

    /// Flow: all well, the footer has no alarm; the device is lost, the alarm is there at once, in words
    /// and a symbol; the device is back, it clears.
    func testTheFooterAlarmFollowsTheStoresStatus() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        XCTAssertTrue(wc.footer.alarmButton.isHidden)
        try send(rig.store, xruns: 5)
        XCTAssertTrue(wc.footer.alarmButton.isHidden, "dropouts are not an alarm")
        rig.store.receive(try ServerMessage.decode(try Fixtures.text("server", "status_device_lost")))
        let button = wc.footer.alarmButton
        XCTAssertFalse(button.isHidden)
        XCTAssertEqual(button.title, loc("footer.alarm") + " " + loc("footer.alarm.deviceLost"))
        XCTAssertEqual(button.accessibilityLabel(), button.title)
        XCTAssertNotNil(button.image)
        try send(rig.store, xruns: 1)
        XCTAssertTrue(button.isHidden, "gone when the device is back")
    }

    func testAnOfflineEngineLeavesNoStaleAlarm() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        rig.store.receive(try ServerMessage.decode(try Fixtures.text("server", "status_device_lost")))
        XCTAssertFalse(wc.footer.alarmButton.isHidden)
        rig.client.stop()
        await assertEventually { wc.footer.alarmButton.isHidden }
    }

    func testNewSnapshotClearsTheStatusUntilTheNextPush() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        rig.store.receive(try ServerMessage.decode(try Fixtures.text("server", "status_device_lost")))
        XCTAssertNotNil(rig.store.status)
        rig.client.requestSnapshot()  // the engine's snapshot
        await assertEventually { rig.store.status == nil }
        XCTAssertTrue(wc.footer.alarmButton.isHidden)
    }

    // MARK: Log window

    private func tail() throws -> [ShowLogEntry] {
        guard case .result(_, .ok(let ok)) = try ServerMessage.decode(try Fixtures.text("server", "result_log_tail")),
            case .logTail(let entries, _, _)? = ok.data
        else { throw XCTSkip("fixture is not a log_tail result") }
        return entries
    }

    private func entry(_ n: Int, level: String = "info") throws -> ShowLogEntry {
        let json =
            #"{"time_ms":\#(1_700_000_000_000 + n),"level":"\#(level)","kind":"engine","message":"record \#(n)"}"#
        return try JSONDecoder().decode(ShowLogEntry.self, from: Data(json.utf8))
    }

    func testLogShowsEngineTailAndIgnoresLogNotices() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        push(rig.store, #"{"type":"log","level":"warn","message":"a notice, also a record"}"#)
        let entries = try tail()
        log.apply(tail: entries, dropped: 0)
        XCTAssertEqual(log.rows.count, entries.count, "`log` notices are the same records as log_entry")
        XCTAssertEqual(log.rows.first?.kind, entries.first?.kind.raw)
        XCTAssertFalse(try XCTUnwrap(log.rows.first).time.isEmpty)
        XCTAssertEqual(log.table.numberOfRows, log.visible.count)
    }

    /// An engine warning in the log reads as the Warnings page words it, never as wire JSON with an id.
    func testALoggedEngineWarningReadsAsWordsNotWireJSON() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        let cue = "00000000-0000-0000-0000-0000000000a1"
        let message = #"warning {\"cue\":\"\#(cue)\",\"type\":\"no_target\"}"#
        let json = #"{"time_ms":1700000000000,"level":"warn","kind":"engine","message":"\#(message)"}"#
        log.apply(tail: [try JSONDecoder().decode(ShowLogEntry.self, from: Data(json.utf8))], dropped: 0)
        let text = try XCTUnwrap(log.rows.first).message
        XCTAssertFalse(text.isEmpty)
        XCTAssertFalse(text.contains(cue), text)
        XCTAssertFalse(text.contains("{"), text)
        XCTAssertFalse(text.contains("no_target"), text)
    }

    /// A log with nothing in it says what belongs there; the sentence goes when a record arrives and
    /// comes back, worded for the filter, when the filter lets none through.
    func testAnEmptyLogSaysSoAndTheSentenceGoesWhenARecordArrives() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        _ = log.window?.contentView
        log.apply(tail: [], dropped: 0)
        let label = try XCTUnwrap(log.emptyLabel)
        XCTAssertFalse(label.isHidden)
        XCTAssertEqual(label.stringValue, loc("log.empty"))
        log.apply(tail: [try entry(1, level: "info")], dropped: 0)
        XCTAssertTrue(label.isHidden, "a record is the log: no sentence over it")
        log.filterPopup.selectItem(at: 3)
        log.filterChanged()
        XCTAssertTrue(log.visible.isEmpty)
        XCTAssertFalse(label.isHidden)
        XCTAssertEqual(label.stringValue, loc("log.empty.filtered"))
    }

    private func logRecord(
        _ n: Int, kind: String, source: String? = nil, message: String? = nil, level: String = "info"
    ) throws -> ShowLogEntry {
        let src = source.map { ",\"source\":\"\($0)\"" } ?? ""
        let json =
            #"{"time_ms":\#(1_700_000_000_000 + n),"level":"\#(level)","kind":"\#(kind)","message":"\#(message ?? "record \(n)")"\#(src)}"#
        return try JSONDecoder().decode(ShowLogEntry.self, from: Data(json.utf8))
    }

    /// Flow: a log with cue starts, a GO, an OSC peer's trigger, an OSC message and a device record;
    /// untick Cue starts and the cue rows go, the OSC trigger with them (a trigger from any source),
    /// while the OSC message and the device row stay; tick it and they return.
    func testLogTicksChooseWhichCueAndOscRecordsAreListed() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        _ = log.window?.contentView
        log.apply(
            tail: [
                try logRecord(1, kind: "cue_start"), try logRecord(2, kind: "go", source: "ui"),
                try logRecord(3, kind: "trigger", source: "osc 10.0.0.5"),
                try logRecord(4, kind: "osc_in", source: "osc 10.0.0.5"), try logRecord(5, kind: "device"),
            ], dropped: 0)
        XCTAssertEqual(log.visible.count, 5)
        log.cueTriggersCheck.performClick(nil)
        XCTAssertEqual(log.visible.map(\.kind), ["osc_in", "device"], "cue starts, GO and the trigger gone")
        XCTAssertEqual(log.table.numberOfRows, 2)
        log.cueTriggersCheck.performClick(nil)
        XCTAssertEqual(log.visible.count, 5)
        // A record that arrives while a tick is off is not listed either.
        log.cueTriggersCheck.performClick(nil)
        push(
            rig.store,
            #"{"type":"log_entry","seq":1,"entry":{"time_ms":1700000000100,"level":"info","kind":"cue_start","message":"late"}}"#
        )
        XCTAssertFalse(log.visible.contains { $0.message == "late" })
    }

    /// Flow: with both ticks off, a warning or error about a cue or OSC input (a wall-clock trigger that
    /// did not start) is still listed; only the routine records go.
    func testLogTicksNeverHideWarningsAndErrors() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        _ = log.window?.contentView
        log.apply(
            tail: [
                try logRecord(1, kind: "cue_start"), try logRecord(2, kind: "trigger", level: "warn"),
                try logRecord(3, kind: "trigger", source: "osc 10.0.0.5", level: "error"),
                try logRecord(4, kind: "trigger", source: "osc 10.0.0.5"),
            ], dropped: 0)
        log.cueTriggersCheck.performClick(nil)
        XCTAssertEqual(log.visible.map(\.level), [.warn, .error])
    }

    /// Flow: the Empty Log button empties the page and it stays empty after a re-read of the engine's tail, until
    /// a newer record arrives.
    func testClearLogsEmptiesThePageAndAReadDoesNotBringTheOldRecordsBack() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        _ = log.window?.contentView
        let entries = try (1...3).map { try logRecord($0, kind: "engine") }
        log.apply(tail: entries, dropped: 0, seq: 3)
        XCTAssertEqual(log.visible.count, 3)
        log.clearButton.performClick(nil)
        XCTAssertTrue(log.visible.isEmpty)
        XCTAssertEqual(log.table.numberOfRows, 0)
        XCTAssertEqual(log.emptyLabel?.stringValue, loc("log.empty"))
        log.apply(tail: entries, dropped: 0, seq: 3)
        XCTAssertTrue(log.visible.isEmpty, "the cleared records are not read back")
        log.apply(tail: entries + [try logRecord(4, kind: "engine")], dropped: 0, seq: 4)
        XCTAssertEqual(log.visible.map(\.message), ["record 4"])
    }

    /// Flow: typing in the search field lists only the records holding the words, any case; emptying it
    /// lists them all; no match says so.
    func testSearchFiltersTheRows() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        _ = log.window?.contentView
        log.apply(
            tail: [
                try logRecord(1, kind: "engine", message: "Opened Demo"),
                try logRecord(2, kind: "device", message: "output lost"),
                try logRecord(3, kind: "engine", message: "opened again"),
            ], dropped: 0)
        log.searchField.stringValue = "OPENED"
        log.filterChanged()
        XCTAssertEqual(log.visible.map(\.message), ["Opened Demo", "opened again"])
        XCTAssertEqual(log.table.numberOfRows, 2)
        log.searchField.stringValue = "device"  // the kind column is searched too
        log.filterChanged()
        XCTAssertEqual(log.visible.map(\.message), ["output lost"])
        log.searchField.stringValue = "zzz"
        log.filterChanged()
        XCTAssertTrue(log.visible.isEmpty)
        XCTAssertEqual(log.emptyLabel?.stringValue, loc("log.empty.filtered"))
        log.searchField.stringValue = ""
        log.filterChanged()
        XCTAssertEqual(log.visible.count, 3)
    }

    func testLevelFilterShowsThatLevelAndWorse() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        log.apply(
            tail: [
                try entry(1, level: "debug"), try entry(2, level: "info"), try entry(3, level: "warn"),
                try entry(4, level: "error"),
            ],
            dropped: 0)
        XCTAssertEqual(log.visible.count, 4)
        for (index, expected) in [(1, 3), (2, 2), (3, 1), (0, 4)] {
            log.filterPopup.selectItem(at: index)
            log.filterChanged()
            XCTAssertEqual(log.visible.count, expected, "filter \(index)")
            XCTAssertEqual(log.table.numberOfRows, expected)
        }
        log.filterPopup.selectItem(at: 3)
        log.filterChanged()
        XCTAssertEqual(log.visible.map(\.level), [.error])
        XCTAssertEqual(log.visible.first?.level.title, "ERROR", "the level is a word, not just a colour")
    }

    func testLogIsBoundedKeepingTheNewest() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        log.apply(tail: try (0..<(LogWindowController.maxRows + 200)).map { try entry($0) }, dropped: 0)
        XCTAssertEqual(log.rows.count, LogWindowController.maxRows)
        XCTAssertEqual(log.rows.last?.message, "record \(LogWindowController.maxRows + 199)")
    }

    /// Refresh shows the real engine's records: it opened the show, then GO started Intro.
    func testRefreshFetchesTheTailFromTheEngine() async throws {
        let rig = try await Rig.open()
        guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await rig.advance(0.1)
        let log = LogWindowController(store: rig.store)
        await log.refresh()
        XCTAssertTrue(log.rows.contains { $0.message.hasPrefix("workspace opened") }, "\(log.rows.map(\.message))")
        let go = try XCTUnwrap(log.rows.first { $0.kind == "go" })
        XCTAssertTrue(go.message.contains("Intro"), go.message)
        XCTAssertTrue(log.rows.contains { $0.kind == "cue_start" })
    }

    /// The engine cannot be asked (the connection is gone): what is shown stays, and the window says so.
    func testFailedRefreshKeepsWhatIsShownAndSaysSo() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        log.apply(tail: [try entry(1)], dropped: 0)
        rig.client.stop()
        await log.refresh()
        XCTAssertEqual(log.rows.map(\.message), ["record 1"])
        XCTAssertEqual(log.note.stringValue, loc("log.tailFailed"))
    }

    private func tails(_ rig: Rig) -> Int {
        rig.wire.requestCount { if case .logTail = $0 { return true } else { return false } }
    }

    private func logEntry(_ seq: UInt64, _ message: String = "m", level: String = "info") -> String {
        #"{"type":"log_entry","seq":\#(seq),"entry":{"time_ms":1,"level":"\#(level)","kind":"cue_fail","message":"\#(message)"}}"#
    }

    /// M18: `log_entry` numbers every record; a jump means some were not pushed, so an open log
    /// window reads `log_tail` again (from the real engine). Consecutive numbers (and a closed
    /// window) read nothing. The pushes past the engine's own records stand for lost ones.
    func testALogEntryGapRereadsTheTailInAnOpenWindow() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        let base = rig.store.logSeq + 100
        push(rig.store, logEntry(base + 1))
        push(rig.store, logEntry(base + 5))  // window closed: nothing read
        await settle()
        XCTAssertEqual(tails(rig), 0)
        XCTAssertEqual(rig.store.logSeq, base + 5)
        log.showWindow(nil)
        defer { log.close() }
        push(rig.store, logEntry(base + 6))
        await settle()
        XCTAssertEqual(tails(rig), 0, "no gap")
        push(rig.store, logEntry(base + 9))
        await assertEventually { self.tails(rig) == 1 }
        await assertEventually("the real engine's records came") {
            log.rows.contains { $0.message.hasPrefix("workspace opened") }
        }
        // A broken or hostile engine's largest number must not overflow the gap check.
        push(rig.store, logEntry(UInt64.max))
        push(rig.store, logEntry(UInt64.max))
        await assertEventually { rig.store.logSeq == UInt64.max }
    }

    /// A burst of gaps is one re-read in flight and at most one after it, never one per gap.
    func testABurstOfLogGapsIsAtMostTwoTailReads() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        log.showWindow(nil)
        defer { log.close() }
        let base = rig.store.logSeq + 100
        // All in one turn, before the engine can answer the first re-read: the ten gaps after the
        // first fold into that one read (a read already out when they come gets one more after it).
        push(rig.store, logEntry(base + 1))
        push(rig.store, logEntry(base + 5))
        for seq in stride(from: base + 9, through: base + 45, by: 4) { push(rig.store, logEntry(seq)) }
        await assertEventually { self.tails(rig) == 1 }
        await assertEventually("the real engine's records came") { !log.rows.isEmpty }
        try await rig.advance()
        await settle()
        XCTAssertEqual(tails(rig), 1, "one read for the whole burst, never one per gap")
    }

    private func pushStatus(_ store: WorkspaceStore, logSeq: UInt64) {
        push(
            store,
            #"{"type":"status","status":{"cpu_percent":1,"engine_load":0.1,"xruns":0,"disk":{"streams":0,"underrun_frames":0,"healthy":true},"device":{"name":"d","state":"ok","sample_rate":48000,"block_frames":256,"channels":2,"latency_ms":9},"log_dropped":0,"log_seq":\#(logSeq),"network_output_disabled":false}}"#
        )
    }

    /// #312: an engine record pushed as `log_entry` shows in an open window without a refresh,
    /// once (a replay at or below a number already shown adds nothing). The real engine pushes the
    /// records GO makes.
    func testAPushedLogEntryAppearsInAnOpenLogWindow() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        log.showWindow(nil)
        defer { log.close() }
        await log.refresh()
        XCTAssertFalse(log.rows.isEmpty)
        let reads = tails(rig)
        guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await rig.advance(0.1)
        await assertEventually("GO's record is pushed") { log.rows.contains { $0.kind == "cue_start" } }
        XCTAssertEqual(tails(rig), reads, "shown from the push, not a re-read")
        XCTAssertFalse(try XCTUnwrap(log.rows.last).time.isEmpty)
        let seq = rig.store.logSeq
        let count = log.rows.count
        push(rig.store, logEntry(seq, "a replay"))
        XCTAssertEqual(log.rows.count, count, "at or below a number already shown: nothing added")
        push(rig.store, logEntry(seq + 1, "cue 4 broke"))
        await assertEventually { log.rows.contains { $0.message == "cue 4 broke" } }
        // The engine also sends the same record as a `log` notice: not a row of its own.
        push(rig.store, #"{"type":"log","level":"info","message":"cue 4 broke"}"#)
        push(rig.store, logEntry(seq + 2, "cue 4 broke"))
        await assertEventually { log.rows.count == count + 2 }
        XCTAssertEqual(log.rows.filter { $0.message == "cue 4 broke" }.count, 2, "two records, not three rows")
    }

    /// #312: a push the hub dropped is noticed from `status.log_seq` alone (nothing follows it),
    /// and the re-read is one tail read.
    func testStatusLogSeqAboveTheLastHeardRereadsTheTailOnce() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        log.showWindow(nil)
        defer { log.close() }
        await log.refresh()
        let heard = rig.store.logSeq + 100
        push(rig.store, logEntry(heard, "heard"))
        await settle()
        let before = tails(rig)
        pushStatus(rig.store, logSeq: heard)
        await settle()
        XCTAssertEqual(tails(rig), before, "status agrees with what was heard")
        pushStatus(rig.store, logSeq: heard + 1)
        await assertEventually { self.tails(rig) == before + 1 }
        await settle()
        XCTAssertEqual(tails(rig), before + 1)
    }

    private func tailMaxes(_ rig: Rig) -> [UInt32?] {
        rig.wire.sent.compactMap {
            if case .request(_, .logTail(let max)) = $0 { return .some(max) } else { return nil }
        }
    }

    /// #129: a gap reads only the missing records (sized to the gap), merged with those held.
    func testAGapReadsOnlyTheMissingRecords() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        log.showWindow(nil)
        defer { log.close() }
        await log.refresh()
        let held = log.rows.count
        XCTAssertGreaterThan(held, 0)
        let last = rig.store.logSeq
        // The engine makes three records; the window hears only the newest (two pushes lost).
        guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await rig.advance(0.1)
        await assertEventually { rig.store.logSeq >= last + 3 }
        let maxesBefore = tailMaxes(rig).count
        push(rig.store, logEntry(rig.store.logSeq + 3, "a record past two lost ones"))
        await assertEventually { self.tailMaxes(rig).count == maxesBefore + 1 }
        XCTAssertEqual(tailMaxes(rig).last, 3, "sized to the gap")
        await settle()
        let messages = log.rows.map { "\($0.time) \($0.message)" }
        XCTAssertEqual(Set(messages).count, messages.count, "merged, none twice")
    }

    /// #312/#129: after an engine restart the numbers start over: pushes below the old tail's
    /// number still show, and the window reads the new run's tail.
    func testANewConnectionResetsTheWindowsRecordNumbers() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        log.showWindow(nil)
        defer { log.close() }
        await log.refresh()
        XCTAssertFalse(log.rows.isEmpty)
        push(rig.store, logEntry(rig.store.logSeq + 50, "a late record of the old run"))
        guard
            case .welcome(_, let snapshot, _) = try ServerMessage.decode(try Fixtures.text("server", "welcome"))
        else {
            return XCTFail("welcome fixture")
        }
        rig.store.receive(.welcome(protocolVersion: 1, snapshot: snapshot, effects: nil))  // a new run's first frame
        XCTAssertTrue(log.rows.isEmpty, "the old run's records are gone")
        push(rig.store, logEntry(1, "first after restart"))
        // Looked at before anything suspends: this engine never restarted, so the re-read the window
        // has asked for answers with the old run's tail, which rightly replaces the made-up record.
        XCTAssertTrue(log.rows.contains { $0.message == "first after restart" })
    }

    /// #312: a same-run resync keeps the record number (a gap after it still shows); a new
    /// connection starts over.
    func testLogSeqSurvivesASnapshotButNotAWelcome() throws {
        let rig = try Rig.offline()
        push(rig.store, logEntry(7))
        XCTAssertEqual(rig.store.logSeq, 7)
        guard
            case .welcome(_, let snapshot, _) = try ServerMessage.decode(try Fixtures.text("server", "welcome"))
        else {
            return XCTFail("welcome fixture")
        }
        rig.store.receive(.snapshot(snapshot))
        XCTAssertEqual(rig.store.logSeq, 7)
        rig.store.receive(.welcome(protocolVersion: 1, snapshot: snapshot, effects: nil))
        XCTAssertEqual(rig.store.logSeq, 0)
    }

    func testDroppedRecordsAreMentioned() throws {
        let rig = try Rig.offline()
        let log = LogWindowController(store: rig.store)
        log.apply(tail: [], dropped: 7)
        XCTAssertEqual(log.note.stringValue, String(format: loc("log.dropped"), 7))
    }

    /// App-made notes (Find Missing Files results, key warnings, the edits-lost line) are local rows: shown
    /// where they happened, kept over a tail re-read and a new run; the engine's own `log`
    /// notices are not (they are records, shown from `log_entry`).
    func testAppNotesShowAndSurviveARereadAndANewRun() async throws {
        let rig = try await Rig.open()
        let log = LogWindowController(store: rig.store)
        let lost = "Edits lost: the workspace was reopened"
        rig.store.receive(.log(.warn, lost))  // the app's own note
        log.showWindow(nil)
        defer { log.close() }
        await log.refresh()
        XCTAssertTrue(log.rows.contains { $0.message.hasPrefix("workspace opened") })
        XCTAssertTrue(log.rows.contains { $0.message == lost })
        push(rig.store, #"{"type":"log","level":"warn","message":"engine notice"}"#)
        XCTAssertFalse(log.rows.contains { $0.message == "engine notice" }, "an engine notice is a record, not a note")
        // A record the engine makes (GO), then a note after it.
        guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await rig.advance(0.1)
        await assertEventually { log.rows.contains { $0.kind == "cue_start" } }
        rig.store.receive(.log(.info, "after the GO"))
        let shown = log.rows.map(\.message)
        XCTAssertEqual(shown.last, "after the GO")
        // A full tail re-read replaces the records, not the notes.
        await log.refresh()
        XCTAssertEqual(log.rows.map(\.message), shown)
        // A note made before the window existed is there too.
        let late = LogWindowController(store: rig.store)
        XCTAssertTrue(late.rows.map(\.message).contains(lost))
        // A new run drops the old records and keeps the notes.
        guard
            case .welcome(_, let snapshot, _) = try ServerMessage.decode(try Fixtures.text("server", "welcome"))
        else {
            return XCTFail("welcome fixture")
        }
        rig.store.receive(.welcome(protocolVersion: 1, snapshot: snapshot, effects: nil))
        XCTAssertEqual(log.rows.map(\.message), [lost, "after the GO"])
    }

    /// The log window must never take the keys from the workspace (GO, transport keys).
    func testLogWindowCanNeverBecomeKey() throws {
        let log = LogWindowController(store: try Rig.offline().store)
        let window = try XCTUnwrap(log.window)
        XCTAssertTrue(window is NSPanel)
        XCTAssertFalse(window.canBecomeKey)
        XCTAssertFalse(window.canBecomeMain)
    }

    /// The log window goes with its workspace's window; none is made just to be closed.
    func testLogWindowClosesWithItsWorkspaceWindow() throws {
        let wc = WorkspaceWindowController(store: try Rig.offline().store)
        wc.window?.close()
        XCTAssertNil(wc.existingStatusWindow, "closing does not make a status window")
        let other = WorkspaceWindowController(store: try Rig.offline().store)
        other.showStatus(.logs)
        let status = try XCTUnwrap(other.existingStatusWindow)
        XCTAssertTrue(status.window?.isVisible == true)
        XCTAssertEqual(status.page, .logs)
        other.window?.close()
        XCTAssertFalse(status.window?.isVisible == true)
    }

    /// Flow: a new workspace's Logs page has OSC received unticked (QLab starts with it off) and a
    /// console's OSC makes no row. Tick it: the workspace's setting is on, and each message that
    /// arrives, a known address or one nothing answers to, is a row naming its address and peer.
    /// Untick it: newer messages make no row, the rows already there stay.
    func testReceivedOscMessagesAreRowsWhileTheReceivedTickIsOn() async throws {
        let engine = try await TestEngine.start(osc: true)
        defer { engine.stop() }
        let rig = try await Rig.open("Demo", on: engine)
        let port = try await rig.store.listenOnOwnOscPort()
        let log = LogWindowController(store: rig.store)
        log.showWindow(nil)
        defer { log.close() }
        await assertEventually { rig.store.model != nil }
        XCTAssertEqual(log.oscInputCheck.state, .off, "off until asked")
        XCTAssertEqual(log.oscOutputCheck.state, .off)
        XCTAssertTrue(log.oscInputCheck.isEnabled)
        let client = try XCTUnwrap(OscTcpClient(port: port))
        func row(_ address: String) -> LogWindowController.Row? {
            log.visible.first { $0.kind == "osc_in" && $0.message == address }
        }
        // Sent while the tick is off; the GO's trigger row proves it arrived.
        client.send("/nothing/before")
        client.send("/go")
        await assertEventually("the GO arrived") {
            try? await rig.advance(0.02)
            return log.visible.contains { $0.kind == "trigger" && $0.source == "osc 127.0.0.1" }
        }
        XCTAssertNil(row("/nothing/before"), "not recorded while the tick is off")
        log.oscInputCheck.performClick(nil)
        XCTAssertEqual(log.oscInputCheck.state, .on)
        await assertEventually("the workspace logs OSC input") { rig.store.isOn(.logOscIn) == true }
        client.send("/nothing/here")
        client.send("/cue/1/name")
        await assertEventually("both messages are rows") {
            try? await rig.advance(0.02)
            return row("/nothing/here") != nil && row("/cue/1/name") != nil
        }
        XCTAssertEqual(row("/nothing/here")?.source, "osc 127.0.0.1")
        XCTAssertEqual(log.oscInputCheck.state, .on, "the tick shows the setting")
        log.oscInputCheck.performClick(nil)
        await assertEventually("the workspace stopped logging OSC input") { rig.store.isOn(.logOscIn) == false }
        client.send("/nothing/after")
        client.send("/go")
        await assertEventually("the second GO arrived") {
            try? await rig.advance(0.02)
            return log.visible.filter { $0.kind == "trigger" && $0.source == "osc 127.0.0.1" }.count >= 2
        }
        XCTAssertNil(row("/nothing/after"))
        XCTAssertNotNil(row("/nothing/here"), "rows recorded while it was on stay")
        XCTAssertEqual(log.oscInputCheck.state, .off)
    }

    /// Flow: a workspace saved with OSC sent ticked opens with the tick on; GO starts a Network cue
    /// that sends an OSC message; the message goes out and the Logs page has a row with its address,
    /// argument and destination. Untick it and the next GO sends the message with no new row.
    func testASentOscMessageIsARowWhileTheSentTickIsOn() async throws {
        let listener = try UDPListener()
        let cueID = "00000000-0000-0000-0000-0000000000a1"
        let cue = try XCTUnwrap(
            JSONValue.parse(
                """
                {"id":"\(cueID)","number":"N","name":"Desk message","notes":"","color":"none",
                 "flagged":false,"armed":true,"pre_wait":0.0,"post_wait":0.0,"continue_mode":"do_not_continue",
                 "triggers":{"hotkey":null,"osc":null},"second_trigger":"nothing","second_trigger_on_release":false,
                 "kind":{"type":"network","destination":"00000000-0000-0000-0000-000000000001","address":"/test",
                         "args":[{"type":"string","value":"hello"}]}}
                """))
        let port = Int64(listener.port)
        let rig = try await Rig.open("Demo") { dir in
            let url = dir.appendingPathComponent("Demo.openlab")
            var file = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
            var workspace = try XCTUnwrap(file["workspace"])
            var patches = try XCTUnwrap(workspace["network_patches"]?.arrayValue)
            patches[0].set("port", .int(port))
            workspace.set("network_patches", .array(patches))
            var lists = try XCTUnwrap(workspace["cue_lists"]?.arrayValue)
            var cues = try XCTUnwrap(lists[0]["cues"]?.arrayValue)
            cues.insert(cue, at: 0)
            lists[0].set("cues", .array(cues))
            workspace.set("cue_lists", .array(lists))
            var settings = try XCTUnwrap(workspace["settings"])
            settings.set("log_osc_out", .bool(true))
            workspace.set("settings", settings)
            file.set("workspace", workspace)
            try file.text().write(to: url, atomically: true, encoding: .utf8)
        }
        let log = LogWindowController(store: rig.store)
        log.showWindow(nil)
        defer { log.close() }
        await assertEventually("the Network cue is in the model") { rig.store.model?.cue(ModelID(cueID)) != nil }
        XCTAssertEqual(log.oscOutputCheck.state, .on, "saved with the workspace")
        XCTAssertEqual(log.oscInputCheck.state, .off)
        func fire() async throws {
            let playhead = TransportAction.setPlayhead(list: TestSnapshots.mainList, cue: ModelID(cueID))
            guard case .success = await rig.store.transport(playhead) else { return XCTFail("playhead") }
            guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        }
        func sent() -> [LogWindowController.Row] { log.visible.filter { $0.kind == "osc_out" } }
        try await fire()
        await assertEventually("the message was sent and is a row") {
            try? await rig.advance(0.05)
            return !sent().isEmpty
        }
        XCTAssertEqual(listener.receiveMessage(), "/test s:hello")
        let row = try XCTUnwrap(sent().first)
        XCTAssertTrue(row.message.hasPrefix("/test \"hello\" to "), row.message)
        log.oscOutputCheck.performClick(nil)
        await assertEventually("the workspace stopped logging OSC output") { rig.store.isOn(.logOscOut) == false }
        try await fire()
        try await rig.advance(0.05)
        XCTAssertEqual(listener.receiveMessage(), "/test s:hello", "sent all the same")
        // The engine records a sent message before sending it: its log, read now, is complete.
        await log.refresh()
        XCTAssertEqual(sent().count, 1, "no row for the second message")
        // A warning is listed whatever the ticks say.
        log.apply(tail: [try logRecord(1, kind: "osc_out", level: "warn")], dropped: 0)
        XCTAssertEqual(log.visible.count, 1)
    }
}
