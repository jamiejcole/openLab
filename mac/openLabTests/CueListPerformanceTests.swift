// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// NFR-24: a 2,000-cue workspace opens fast and edits without lag. The deadlines are generous (tens
/// of times the measured cost on a laptop) so a slow CI runner does not flake; the scaling test
/// compares the same work at 200 and 2,000 cues, which does not depend on the machine's speed.
@MainActor
final class CueListPerformanceTests: XCTestCase {
    typealias H = CueListHarness

    private func seconds(_ body: () throws -> Void) rethrows -> Double {
        let clock = ContinuousClock()
        let d = try clock.measure(body)
        return Double(d.components.seconds) + Double(d.components.attoseconds) / 1e18
    }

    private func bigHarness(_ n: Int) async throws -> CueListHarness {
        try await H(snapshot: TestSnapshots.bigSnapshot(cues: n), collapsed: false)
    }

    /// `count` renames spread across the list, as decoded messages (revision filled in on send).
    private func renames(_ h: CueListHarness, count: Int) throws -> [String] {
        let cues = h.store.model?.cueLists.first?.cues ?? []
        return try (0..<count).map { i in
            let c = cues[(i * 7 + 3) % cues.count]
            let json = TestSnapshots.cueJSON(
                id: c.id.raw, number: c.number, name: "Renamed \(i)", kind: TestSnapshots.audioKind("media/x.wav"))
            return try H.upsertJSON(json, index: (i * 7 + 3) % cues.count)
        }
    }

    private func send(_ h: CueListHarness, _ upserts: [String]) throws {
        for u in upserts { try h.change(upserts: [u]) }
    }

    func testWorkspaceOf2000CuesBuilds() async throws {
        let h = try await bigHarness(2000)
        XCTAssertEqual(h.vc.nodeCount, 2000)
        XCTAssertEqual(h.spy.numberOfRows, 2000)  // groups open expanded
    }

    func testSnapshotDecodeAndApplyOf2000CuesAreFast() async throws {
        let h = try await bigHarness(2000)
        var snap = TestSnapshots.bigSnapshot(cues: 2000)
        snap.set("revision", .int(1000))
        let text = try JSONValue.object(["type": .string("snapshot"), "snapshot": snap]).text()
        var message: ServerMessage?
        let decode = try seconds { message = try ServerMessage.decode(text) }
        let apply = seconds { h.store.receive(message ?? .unknown(type: "")) }
        print(
            "perf: 2000-cue snapshot, \(text.utf8.count / 1024) KiB: decode \(decode * 1000) ms, store+list apply \(apply * 1000) ms"
        )
        // Debug-build decode on a shared CI runner measured 2.2 s; this guards against a gross
        // regression only. Real decode cost is tracked by the off-main-actor decode task.
        XCTAssertLessThan(decode, 8.0)
        // Apply takes 0.11 s on a laptop and, for the same code, 0.2 s to 1.0 s on the shared CI runners
        // (six runs measured): the gross regression this guards against (a reload per row, work that
        // grows with the square of the list) costs far more than 2 s. The single whole reload is
        // checked below on its own.
        XCTAssertLessThan(apply, 2.0)
        XCTAssertEqual(h.vc.nodeCount, 2000)
        XCTAssertEqual(h.spy.wholeReloads, 1)
    }

    func testHundredSingleCueUpsertsAt2000CuesAreFast() async throws {
        let h = try await bigHarness(2000)
        let upserts = try renames(h, count: 100)
        let total = try seconds { try send(h, upserts) }
        print("perf: 100 single-cue upserts at 2000 cues (decode + store + list): \(total * 1000) ms")
        XCTAssertLessThan(total, 2.0)
        XCTAssertEqual(h.spy.wholeReloads, 0)
    }

    /// An edit in place looks at the same number of cues however long the list is. Counted, not
    /// timed, so it holds on any machine.
    func testEditInPlaceVisitsTheSameNumberOfCuesAtAnyListLength() async throws {
        func visits(_ n: Int) async throws -> Int {
            let h = try await bigHarness(n)
            let upserts = try renames(h, count: 50)
            WorkspaceStore.cueVisits = 0
            try send(h, upserts)
            return WorkspaceStore.cueVisits
        }
        let small = try await visits(200)
        let large = try await visits(2000)
        XCTAssertEqual(large, small)
        XCTAssertLessThanOrEqual(large, 50 * 2)
    }

    /// A show whose device is gone has every cue broken: the Warnings rows, made again at each message about
    /// one of them, cost what the show has cues and not the square of it, or a GO's key waits behind them.
    /// Four times the cues are 4 times the work when it is linear, 16 when it is not.
    func testWarningRowsOfAShowWithEveryCueBrokenGrowWithItsLength() async throws {
        func cost(_ n: Int) async throws -> Double {
            let h = try await bigHarness(n)
            let patch = "00000000-0000-0000-0000-000000000001"
            let problem = #"{"type":"device_unavailable","patch":"\#(patch)","resolution":{"type":"unmapped"}}"#
            func ids(_ cues: [Cue]) -> [ModelID] { cues.flatMap { [$0.id] + ids($0.children) } }
            let changes = ids(h.store.model?.cueLists.first?.cues ?? []).map {
                #"{"type":"problems","cue":"\#($0)","problems":[\#(problem)]}"#
            }
            let seq = h.store.runtimeSeq + 1
            let message = #"{"type":"runtime","seq":\#(seq),"changes":[\#(changes.joined(separator: ","))]}"#
            XCTAssertEqual(h.store.receive(try ServerMessage.decode(message)), .applied)
            var rows = 0
            let t = seconds { for _ in 0..<5 { rows = WarningRows.make(store: h.store).count } }
            XCTAssertEqual(rows, n)
            return t
        }
        let small = try await cost(1000)
        let large = try await cost(4000)
        print("perf: the warning rows of 1000 and 4000 broken cues: \(small * 200) ms, \(large * 200) ms")
        XCTAssertLessThan(large, small * 10)
    }

    /// Every cue of a show runs and one of them pauses and goes on: the Active Cues list looks each running
    /// cue up at each message, which costs what the show has cues and not the square of it.
    /// Four times the cues are 4 times the work when it is linear, 16 when it is not.
    func testActiveCuesOfAShowWithEveryCueRunningGrowWithItsLength() async throws {
        func cost(_ n: Int) async throws -> Double {
            let h = try await bigHarness(n)
            let side = SidebarViewController(store: h.store)
            func ids(_ cues: [Cue]) -> [ModelID] { cues.flatMap { [$0.id] + ids($0.children) } }
            let cues = ids(h.store.model?.cueLists.first?.cues ?? [])
            func tell(_ cues: [ModelID], _ state: String) throws {
                let changes = cues.map { #"{"type":"cue_state","cue":"\#($0)","state":"\#(state)"}"# }
                let seq = h.store.runtimeSeq + 1
                let message = #"{"type":"runtime","seq":\#(seq),"changes":[\#(changes.joined(separator: ","))]}"#
                XCTAssertEqual(h.store.receive(try ServerMessage.decode(message)), .applied)
            }
            try tell(cues, "running")
            XCTAssertEqual(side.activeCues, cues)
            let last = try XCTUnwrap(cues.last)
            let t = try seconds {
                for _ in 0..<5 {
                    try tell([last], "paused")
                    try tell([last], "running")
                }
            }
            XCTAssertEqual(side.activeCues, cues, "the same rows in the same order")
            return t
        }
        let small = try await cost(1000)
        let large = try await cost(4000)
        print("perf: a state message with 1000 and 4000 cues running: \(small * 100) ms, \(large * 100) ms")
        XCTAssertLessThan(large, small * 10)
    }

    func testRuntimeAndProgressTicksAt2000CuesTouchOnlyTheirRows() async throws {
        let h = try await bigHarness(2000)
        let ids = (h.store.model?.cueLists.first?.cues ?? []).prefix(5).map(\.id)
        let items = ids.map { #"{"cue":"\#($0)","elapsed":1.0,"remaining":2.0}"# }.joined(separator: ",")
        let msg = try ServerMessage.decode(#"{"type":"progress","items":[\#(items)]}"#)
        h.spy.resetCounts()
        let t = seconds { for _ in 0..<100 { h.store.receive(msg) } }
        print("perf: 100 progress ticks of 5 rows at 2000 cues: \(t * 1000) ms")
        XCTAssertLessThan(t, 1.0)
        XCTAssertEqual(h.spy.rowsReloaded, 500)
        XCTAssertEqual(h.spy.wholeReloads, 0)
    }
}
