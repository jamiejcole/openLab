// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import XCTest

@testable import openLab

/// A count a look off the main thread can bump.
final class LockedCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    func bump() {
        lock.lock()
        defer { lock.unlock() }
        count += 1
    }
    var value: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }
}

/// Counts what the cue list asks of the table, so tests can tell a targeted update from a reload.
final class SpyOutlineView: NSOutlineView {
    var wholeReloads = 0
    var inserts = 0
    var removals = 0
    var moves = 0
    var itemReloads = 0
    var rowReloads: [(rows: IndexSet, columns: IndexSet)] = []

    override func reloadData() {
        wholeReloads += 1
        super.reloadData()
    }
    override func insertItems(
        at indexes: IndexSet, inParent parent: Any?, withAnimation: NSTableView.AnimationOptions = []
    ) {
        inserts += indexes.count
        super.insertItems(at: indexes, inParent: parent, withAnimation: withAnimation)
    }
    override func removeItems(
        at indexes: IndexSet, inParent parent: Any?, withAnimation: NSTableView.AnimationOptions = []
    ) {
        removals += indexes.count
        super.removeItems(at: indexes, inParent: parent, withAnimation: withAnimation)
    }
    override func moveItem(at fromIndex: Int, inParent oldParent: Any?, to toIndex: Int, inParent newParent: Any?) {
        moves += 1
        super.moveItem(at: fromIndex, inParent: oldParent, to: toIndex, inParent: newParent)
    }
    override func reloadItem(_ item: Any?, reloadChildren: Bool) {
        itemReloads += 1
        super.reloadItem(item, reloadChildren: reloadChildren)
    }
    override func reloadData(forRowIndexes rowIndexes: IndexSet, columnIndexes: IndexSet) {
        rowReloads.append((rowIndexes, columnIndexes))
        super.reloadData(forRowIndexes: rowIndexes, columnIndexes: columnIndexes)
    }

    /// inserts, removals, moves, whole-table reloads.
    var counts: [Int] { [inserts, removals, moves, wholeReloads] }
    var rowsReloaded: Int { rowReloads.reduce(0) { $0 + $1.rows.count } }
    func resetCounts() {
        (wholeReloads, inserts, removals, moves, itemReloads) = (0, 0, 0, 0, 0)
        rowReloads = []
    }
}

@MainActor
final class CueListHarness {
    let rig: Rig
    let spy = SpyOutlineView()
    let vc: CueListViewController
    var store: WorkspaceStore { rig.store }

    static let list = TestSnapshots.mainList.raw
    static let group: ModelID = "00000000-0000-0000-0000-000000000020"
    static let door: ModelID = "00000000-0000-0000-0000-000000000021"
    static let rain: ModelID = "00000000-0000-0000-0000-000000000022"
    static let radio: ModelID = "00000000-0000-0000-0000-000000000023"
    static let intro: ModelID = "00000000-0000-0000-0000-00000000000a"
    static let fade: ModelID = "00000000-0000-0000-0000-00000000000b"

    /// The list shows `snapshot` (default: `demoSnapshot()`) with no engine (`Rig.offline`): what
    /// the list does with what the engine sends. `rig`: a real-engine rig to show instead. The table
    /// has a size so rows exist.
    init(snapshot: JSONValue? = nil, collapsed: Bool = true, rig real: Rig? = nil) async throws {
        if let real {
            rig = real
        } else {
            rig = try Rig.offline(snapshot ?? Self.demoSnapshot())
        }
        vc = CueListViewController(store: rig.store, outlineView: spy)
        vc.view.frame = NSRect(x: 0, y: 0, width: 1000, height: 600)
        vc.view.layoutSubtreeIfNeeded()
        // Groups open expanded; most tests want the compact list.
        func collapse(_ nodes: [CueNode]) {
            for n in nodes where n.isGroup {
                collapse(n.children)
                spy.collapseItem(n)
            }
        }
        if collapsed { collapse(vc.roots) }
        spy.resetCounts()
    }

    func receive(_ json: String) throws {
        XCTAssertEqual(store.receive(try ServerMessage.decode(json)), .applied)
    }

    /// The demo show (mac/TestShows/Demo) as the engine would send it mid-show: the golden welcome's
    /// runtime state (Intro running, the Fade at the playhead and reported broken, Intro's probed
    /// length) plus, in the group, Door slam loaded, Rain paused and Radio broken by a lost device,
    /// with Door slam's and Rain's probed lengths.
    static func demoSnapshot() throws -> JSONValue {
        var s = try TestSnapshots.show("Demo")
        let welcome = try XCTUnwrap(Fixtures.json("server", "welcome")["snapshot"])
        for key in ["revision", "runtime_seq", "problems", "group_warnings", "playheads", "warnings"] {
            s.set(key, welcome[key] ?? .null)
        }
        func state(_ cue: ModelID, _ state: String, reason: String? = nil) -> JSONValue {
            var o: [String: JSONValue] = ["cue": .string(cue.raw), "state": .string(state)]
            if let reason { o["reason"] = .string(reason) }
            return .object(o)
        }
        s.set(
            "cue_states",
            .array([
                state(TestSnapshots.intro, "running"), state(TestSnapshots.door, "loaded"),
                state(TestSnapshots.rain, "paused"), state(TestSnapshots.radio, "broken", reason: "device_lost"),
            ]))
        func length(_ cue: ModelID, _ file: Double, trimmed: Double, duration: Double) -> JSONValue {
            .object([
                "cue": .string(cue.raw), "file": .double(file), "trimmed": .double(trimmed),
                "duration": .double(duration),
            ])
        }
        s.set(
            "media_durations",
            .array([
                length(TestSnapshots.intro, 62.5, trimmed: 60, duration: 120),
                length(TestSnapshots.door, 1.25, trimmed: 1.25, duration: 1.25),
                length(TestSnapshots.rain, 95.5, trimmed: 95.5, duration: 95.5),
            ]))
        return s
    }

    static func upsertJSON(_ cue: JSONValue, parent: ModelID? = nil, index: Int) throws -> String {
        let p = parent.map { "\"\($0)\"" } ?? "null"
        return #"{"type":"cue","list":"\#(list)","parent":\#(p),"index":\#(index),"cue":\#(try cue.text())}"#
    }

    func change(upserts: [String] = [], deletes: [ModelID] = []) throws {
        let d = deletes.map { #"{"type":"cue","id":"\#($0)"}"# }.joined(separator: ",")
        try receive(
            #"{"type":"model_changed","revision":\#(store.revision + 1),"upserts":[\#(upserts.joined(separator: ","))],"deletes":[\#(d)]}"#
        )
    }

    func runtime(_ changes: String) throws {
        try receive(#"{"type":"runtime","seq":\#(store.runtimeSeq + 1),"changes":[\#(changes)]}"#)
    }

    func cue(
        _ id: String, _ name: String, kind: JSONValue = TestSnapshots.audioKind("media/x.wav"), color: String = "none"
    )
        -> JSONValue
    {
        TestSnapshots.cueJSON(id: id, number: nil, name: name, kind: kind, color: color)
    }

    /// The ids in table order, top to bottom.
    func visibleIDs() -> [ModelID] {
        (0..<spy.numberOfRows).compactMap { (spy.item(atRow: $0) as? CueNode)?.id }
    }

    func cell(_ column: String, _ id: ModelID) -> CueCell? {
        let row = spy.row(forItem: vc.node(id))
        let col = spy.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        return spy.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell
    }
}

@MainActor
final class CueListTests: XCTestCase {
    typealias H = CueListHarness

    // MARK: Model mapping

    func testTreeMatchesTheModel() async throws {
        let h = try await H()
        XCTAssertEqual(h.vc.roots.map(\.id), [H.intro, H.fade, H.group])
        let group = try XCTUnwrap(h.vc.node(H.group))
        XCTAssertEqual(group.children.map(\.id), [H.door, H.rain, H.radio])
        XCTAssertTrue(group.children.allSatisfy { $0.parent === group })
        XCTAssertEqual(h.vc.nodeCount, 6)
        XCTAssertEqual(h.vc.listID?.raw, H.list)
    }

    func testGroupsOpenExpandedAndCollapseToTheirRow() async throws {
        let h = try await H(collapsed: false)
        XCTAssertEqual(h.visibleIDs(), [H.intro, H.fade, H.group, H.door, H.rain, H.radio])
        // A group the engine adds later opens expanded too; one that was collapsed and moves stays so.
        let kids = [h.cue("00000000-0000-0000-0000-0000000000a1", "Kid")]
        let g = TestSnapshots.cueJSON(
            id: "00000000-0000-0000-0000-0000000000a0", number: nil, name: "New", kind: TestSnapshots.groupKind(kids))
        try h.change(upserts: [try H.upsertJSON(g, index: 0)])
        XCTAssertEqual(
            h.visibleIDs().prefix(2).map(\.raw),
            ["00000000-0000-0000-0000-0000000000a0", "00000000-0000-0000-0000-0000000000a1"])
        h.spy.collapseItem(try XCTUnwrap(h.vc.node(H.group)))
        let current = try XCTUnwrap(h.store.model?.cue(H.group))
        let regroup = TestSnapshots.cueJSON(
            id: H.group.raw, number: "2", name: "Act One",
            kind: TestSnapshots.groupKind(
                current.children.map { h.cue($0.id.raw, $0.name) }))
        try h.change(upserts: [try H.upsertJSON(regroup, index: 0)], deletes: [H.group])
        XCTAssertFalse(h.spy.isItemExpanded(try XCTUnwrap(h.vc.node(H.group))))
        XCTAssertFalse(h.visibleIDs().contains(H.door))
    }

    func testGroupsStartCollapsedAndExpandToTheirChildren() async throws {
        let h = try await H()
        XCTAssertEqual(h.visibleIDs(), [H.intro, H.fade, H.group])
        let group = try XCTUnwrap(h.vc.node(H.group))
        XCTAssertTrue(h.spy.isExpandable(group))
        XCTAssertFalse(h.spy.isExpandable(try XCTUnwrap(h.vc.node(H.intro))))
        h.spy.expandItem(group)
        XCTAssertEqual(h.visibleIDs(), [H.intro, H.fade, H.group, H.door, H.rain, H.radio])
        h.spy.collapseItem(group)
        XCTAssertEqual(h.visibleIDs().count, 3)
    }

    func testColumnsAreQLabOrder() {
        XCTAssertEqual(
            CueListViewController.columns.map(\.id),
            ["status", "number", "name", "target", "preWait", "duration", "postWait", "continue"])
    }

    /// A default name follows a chain: Fade 4 of Fade 3 of Intro. Renaming Intro redraws row 4 at once
    /// (read with no click in between, which would repaint it).
    func testRenamingATargetRedrawsTheDefaultNamesThatFollowItDownTheChain() async throws {
        let h = try await H()
        let fade = try XCTUnwrap(h.store.model?.cue(H.fade))
        var second = fade.raw
        let fourth: ModelID = "00000000-0000-0000-0000-0000000000f4"
        second.set("id", .string(fourth.raw))
        second.set("number", .null)
        var kind = try XCTUnwrap(second["kind"])
        kind.set("target", .string(H.fade.raw))
        second.set("kind", kind)
        try h.change(upserts: [try H.upsertJSON(second, index: 2)])
        XCTAssertEqual(h.cell("name", fourth)?.label.stringValue, "fade and stop fade and stop Intro")
        var intro = try XCTUnwrap(h.store.model?.cue(H.intro)).raw
        intro.set("name", .string("entrance"))
        try h.change(upserts: [try H.upsertJSON(intro, index: 0)])
        XCTAssertEqual(h.cell("name", H.fade)?.label.stringValue, "fade and stop entrance")
        XCTAssertEqual(h.cell("name", fourth)?.label.stringValue, "fade and stop fade and stop entrance")
    }

    func testCellsShowNumberNameTargetAndTimes() async throws {
        let h = try await H()
        XCTAssertEqual(h.cell("number", H.intro)?.label.stringValue, "1")
        XCTAssertEqual(h.cell("name", H.intro)?.label.stringValue, "Intro")
        XCTAssertEqual(h.cell("target", H.intro)?.label.stringValue, "")
        // The fade cue has no name and no number: its default name follows the cue it fades, and it points at cue 1.
        XCTAssertEqual(h.cell("name", H.fade)?.label.stringValue, "fade and stop Intro")
        XCTAssertEqual(h.cell("duration", H.fade)?.label.stringValue, "00:05.00")
        XCTAssertEqual(h.cell("target", H.fade)?.label.stringValue, "1")
        // Zero waits show as a dimmed 00:00.00, a non-zero one in the normal colour.
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.stringValue, "00:00.00")
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.textColor, .secondaryLabelColor)
        var timed = TestSnapshots.cueJSON(
            id: H.intro.raw, number: "1", name: "Intro", kind: TestSnapshots.audioKind("media/a.wav"), preWait: 1.5)
        timed.set("armed", .bool(true))
        try h.change(upserts: [try H.upsertJSON(timed, index: 0)])
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.stringValue, "00:01.50")
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.textColor, .labelColor)
        XCTAssertEqual(h.cell("continue", H.intro)?.images[0].isHidden, true)
    }

    func testTimeFormat() {
        XCTAssertEqual(CueTime.running(0), "00:00.00")
        XCTAssertEqual(CueTime.running(1), "00:01.00")
        XCTAssertEqual(CueTime.running(60), "01:00.00")
        XCTAssertEqual(CueTime.running(65.254), "01:05.25")
        // A stored time keeps its millisecond, so an edit field opened and closed changes nothing.
        XCTAssertEqual(CueTime.format(65.254), "01:05.254")
        XCTAssertEqual(CueTime.format(65.25), "01:05.25")
        XCTAssertEqual(CueTime.running(3661.5), "1:01:01.50")
        XCTAssertEqual(CueTime.running(.nan), "")
        XCTAssertEqual(CueTime.running(-1), "")
        XCTAssertEqual(CueTime.progress(elapsed: 2, remaining: 3), "00:02.00 / 00:05.00")
        XCTAssertEqual(CueTime.progress(elapsed: 2, remaining: nil), "00:02.00")
    }

    func testColourTintsRowFlagIsInStatusColumnAndContinueHasLabel() async throws {
        let h = try await H()
        let h2 = h.vc
        h.spy.expandItem(try XCTUnwrap(h2.node(H.group)))
        let name = try XCTUnwrap(h.cell("name", H.rain))
        // A colour adds no marker to the Name column; the flag is a status-column icon.
        XCTAssertTrue(name.images.allSatisfy(\.isHidden))
        let status = try XCTUnwrap(h.cell("status", H.rain))
        XCTAssertFalse(status.images[3].isHidden)
        XCTAssertEqual(status.images[3].accessibilityLabel(), loc("cue.flagged"))
        // A flagged cue inside a group: the open group shows no flag, the collapsed one a hollow flag.
        XCTAssertTrue(try XCTUnwrap(h.cell("status", H.group)).images[3].isHidden)
        h.spy.collapseItem(try XCTUnwrap(h2.node(H.group)))
        let groupFlag = try XCTUnwrap(h.cell("status", H.group)).images[3]
        XCTAssertEqual(groupFlag.accessibilityLabel(), loc("cue.flagged.inside"))
        h.spy.expandItem(try XCTUnwrap(h2.node(H.group)))
        // Row tint is the colour; a cue with no colour has none.
        let row = try XCTUnwrap(
            h.spy.rowView(atRow: h.spy.row(forItem: h2.node(H.rain)), makeIfNecessary: true) as? CueRowView)
        XCTAssertEqual(row.tint, NSColor.systemBlue)
        let plain = try XCTUnwrap(h.spy.rowView(atRow: 0, makeIfNecessary: true) as? CueRowView)
        XCTAssertNil(plain.tint)
    }

    func testCollapsedGroupFlagFollowsAChildFlaggedByTheEngine() async throws {
        let h = try await H()
        h.spy.collapseItem(try XCTUnwrap(h.vc.node(H.group)))
        func groupFlag() throws -> NSImageView { try XCTUnwrap(h.cell("status", H.group)).images[3] }
        XCTAssertFalse(try groupFlag().isHidden, "Rain is flagged")
        func rain(flagged: Bool) throws -> String {
            var json = TestSnapshots.cueJSON(
                id: H.rain.raw, number: "2.2", name: "Rain", kind: TestSnapshots.audioKind("media/r.wav"))
            json.set("flagged", .bool(flagged))
            return try H.upsertJSON(json, parent: H.group, index: 1)
        }
        // Only the child is upserted; the collapsed group's row must still redraw.
        try h.change(upserts: [try rain(flagged: false)])
        XCTAssertTrue(try groupFlag().isHidden)
        try h.change(upserts: [try rain(flagged: true)])
        XCTAssertEqual(try groupFlag().accessibilityLabel(), loc("cue.flagged.inside"))
        try h.change(deletes: [H.rain])
        XCTAssertTrue(try groupFlag().isHidden, "a deleted flagged child clears the flag")
    }

    func testDisarmedCueIsDimmed() async throws {
        let h = try await H()
        var cue = TestSnapshots.cueJSON(
            id: H.intro.raw, number: "1", name: "Intro", kind: TestSnapshots.audioKind("media/a.wav"))
        cue.set("armed", .bool(false))
        try h.change(upserts: [try H.upsertJSON(cue, index: 0)])
        XCTAssertEqual(h.cell("name", H.intro)?.label.alphaValue, 0.5)
        XCTAssertEqual(h.cell("name", H.fade)?.label.alphaValue, 1)
    }

    // MARK: Incremental updates

    func testInsertIsOneRowInsertNotAReload() async throws {
        let h = try await H()
        try h.change(upserts: [try H.upsertJSON(h.cue("00000000-0000-0000-0000-0000000000f1", "New"), index: 1)])
        XCTAssertEqual(h.vc.roots.map(\.id.raw).count, 4)
        XCTAssertEqual(h.visibleIDs()[1].raw, "00000000-0000-0000-0000-0000000000f1")
        XCTAssertEqual(h.spy.counts, [1, 0, 0, 0])
    }

    func testDeleteIsOneRowRemoval() async throws {
        let h = try await H()
        try h.change(deletes: [H.fade])
        XCTAssertEqual(h.visibleIDs(), [H.intro, H.group])
        XCTAssertNil(h.vc.node(H.fade))
        XCTAssertEqual(h.spy.counts, [0, 1, 0, 0])
    }

    func testDeletingAGroupForgetsItsChildren() async throws {
        let h = try await H()
        try h.change(deletes: [H.group])
        XCTAssertEqual(h.vc.nodeCount, 2)
        XCTAssertNil(h.vc.node(H.rain))
        XCTAssertEqual(h.spy.removals, 1)
    }

    func testChangeInPlaceReloadsThatRowOnly() async throws {
        let h = try await H()
        let renamed = TestSnapshots.cueJSON(
            id: H.intro.raw, number: "1", name: "Overture", kind: TestSnapshots.audioKind("media/a.wav"))
        try h.change(upserts: [try H.upsertJSON(renamed, index: 0)])
        XCTAssertEqual(h.cell("name", H.intro)?.label.stringValue, "Overture")
        XCTAssertEqual(h.spy.counts + [h.spy.itemReloads], [0, 0, 0, 0, 1])
    }

    func testMoveWithinTheListIsOneMoveAndKeepsOrderEqualToTheStore() async throws {
        let h = try await H()
        // The engine sends a group with its whole subtree; use the store's own copy for the children.
        let current = try XCTUnwrap(h.store.model?.cue(H.group))
        XCTAssertEqual(current.children.count, 3)
        var json = TestSnapshots.cueJSON(
            id: H.group.raw, number: "2", name: "Act One",
            kind: TestSnapshots.groupKind(
                current.children.map { c in
                    TestSnapshots.cueJSON(
                        id: c.id.raw, number: c.number, name: c.name, kind: TestSnapshots.audioKind("media/z.wav"))
                }), color: "green")
        json.set("flagged", .bool(false))
        try h.change(upserts: [try H.upsertJSON(json, index: 0)])
        XCTAssertEqual(h.vc.roots.map(\.id), [H.group, H.intro, H.fade])
        XCTAssertEqual(h.vc.roots.map(\.id), h.store.model?.cueLists.first?.cues.map(\.id))
        XCTAssertEqual(h.visibleIDs(), [H.group, H.intro, H.fade])
        XCTAssertEqual(h.spy.counts, [0, 0, 1, 0])
    }

    func testMovingDownTheListLandsAtTheEnginesIndex() async throws {
        let h = try await H()
        let intro = TestSnapshots.cueJSON(
            id: H.intro.raw, number: "1", name: "Intro", kind: TestSnapshots.audioKind("media/a.wav"))
        try h.change(upserts: [try H.upsertJSON(intro, index: 1)])
        XCTAssertEqual(h.vc.roots.map(\.id), [H.fade, H.intro, H.group])
        XCTAssertEqual(h.visibleIDs(), [H.fade, H.intro, H.group])
        try h.change(upserts: [try H.upsertJSON(intro, index: 2)])
        XCTAssertEqual(h.visibleIDs(), [H.fade, H.group, H.intro])
        XCTAssertEqual(h.visibleIDs(), h.store.model?.cueLists.first?.cues.map(\.id))
        XCTAssertEqual(h.spy.moves, 2)
    }

    func testMoveIntoAGroupMatchesTheStoreAndChildrenKeepTheirParent() async throws {
        let h = try await H()
        // Engine form of a move: a delete, then an upsert of the group that now holds the cue.
        let current = try XCTUnwrap(h.store.model?.cue(H.group))
        var kids = current.children.map { c in
            TestSnapshots.cueJSON(
                id: c.id.raw, number: c.number, name: c.name, kind: TestSnapshots.audioKind("media/z.wav"))
        }
        kids.insert(h.cue(H.fade.raw, "Fade moved"), at: 0)
        let group = TestSnapshots.cueJSON(
            id: H.group.raw, number: "2", name: "Act One", kind: TestSnapshots.groupKind(kids))
        try h.change(upserts: [try H.upsertJSON(group, index: 1)], deletes: [H.fade])
        let node = try XCTUnwrap(h.vc.node(H.group))
        XCTAssertEqual(node.children.map(\.id), [H.fade, H.door, H.rain, H.radio])
        XCTAssertEqual(h.vc.node(H.fade)?.parent, node)
        XCTAssertEqual(h.vc.roots.map(\.id), [H.intro, H.group])
        XCTAssertEqual(h.vc.nodeCount, 6)
        XCTAssertEqual(h.spy.wholeReloads, 0)
    }

    func testGroupChildChangeKeepsExpansionOfTheGroup() async throws {
        let h = try await H()
        let group = try XCTUnwrap(h.vc.node(H.group))
        h.spy.expandItem(group)
        let kids = [
            TestSnapshots.cueJSON(
                id: H.door.raw, number: "2.1", name: "Door slam", kind: TestSnapshots.audioKind("media/d.wav")),
            TestSnapshots.cueJSON(
                id: H.rain.raw, number: "2.2", name: "Storm", kind: TestSnapshots.audioKind("media/r.wav")),
        ]
        let json = TestSnapshots.cueJSON(
            id: H.group.raw, number: "2", name: "Act One", kind: TestSnapshots.groupKind(kids))
        try h.change(upserts: [try H.upsertJSON(json, index: 2)])
        XCTAssertTrue(h.spy.isItemExpanded(group))
        XCTAssertEqual(h.visibleIDs(), [H.intro, H.fade, H.group, H.door, H.rain])
        XCTAssertNil(h.vc.node(H.radio))
        XCTAssertEqual(h.cell("name", H.rain)?.label.stringValue, "Storm")
        XCTAssertEqual(h.spy.wholeReloads, 0)
    }

    func testACueThatStopsBeingAGroupLosesItsChildren() async throws {
        let h = try await H()
        let memo = TestSnapshots.cueJSON(
            id: H.group.raw, number: "2", name: "Act One", kind: .object(["type": .string("memo")]))
        try h.change(upserts: [try H.upsertJSON(memo, index: 2)])
        XCTAssertEqual(h.vc.node(H.group)?.children.count, 0)
        XCTAssertNil(h.vc.node(H.rain))
        XCTAssertEqual(h.vc.nodeCount, 3)
        XCTAssertFalse(h.spy.isExpandable(try XCTUnwrap(h.vc.node(H.group))))
    }

    func testChildUpsertUnderAnExpandedGroupInsertsOneRow() async throws {
        let h = try await H()
        h.spy.expandItem(try XCTUnwrap(h.vc.node(H.group)))
        h.spy.resetCounts()
        let id = "00000000-0000-0000-0000-0000000000f2"
        try h.change(upserts: [try H.upsertJSON(h.cue(id, "Kid"), parent: H.group, index: 1)])
        XCTAssertEqual(h.visibleIDs().map(\.raw)[4], id)
        XCTAssertEqual(h.vc.node(H.group)?.children.count, 4)
        XCTAssertEqual([h.spy.inserts, h.spy.wholeReloads], [1, 0])
    }

    func testRenameRefreshesTheTargetCellOfCuesThatPointAtIt() async throws {
        let h = try await H()
        let target = TestSnapshots.cueJSON(
            id: H.intro.raw, number: nil, name: "Overture", kind: TestSnapshots.audioKind("media/a.wav"))
        var fade = TestSnapshots.cueJSON(
            id: H.fade.raw, number: nil, name: "",
            kind: .object(["type": .string("fade"), "target": .string(H.intro.raw), "duration": .double(5)]))
        fade.set("armed", .bool(true))
        try h.change(upserts: [try H.upsertJSON(fade, index: 1)])
        XCTAssertEqual(h.cell("target", H.fade)?.label.stringValue, "1")
        h.spy.resetCounts()
        try h.change(upserts: [try H.upsertJSON(target, index: 0)])
        XCTAssertEqual(h.cell("target", H.fade)?.label.stringValue, "Overture")
        let fadeRow = h.spy.row(forItem: h.vc.node(H.fade))
        XCTAssertTrue(h.spy.rowReloads.contains { $0.rows.contains(fadeRow) })
    }

    func testSnapshotReloadsOnceAndKeepsSelectionAndExpansion() async throws {
        let h = try await H()
        h.spy.expandItem(try XCTUnwrap(h.vc.node(H.group)))
        h.vc.select([H.fade, H.rain])
        h.spy.resetCounts()
        var next = try H.demoSnapshot()
        next.set("revision", .int(900))
        let message = try ServerMessage.decode(
            try JSONValue.object(["type": .string("snapshot"), "snapshot": next]).text())
        h.store.receive(message)
        XCTAssertEqual(h.spy.wholeReloads, 1)
        XCTAssertEqual(Set(h.vc.selectedIDs()), [H.fade, H.rain])
        XCTAssertTrue(h.spy.isItemExpanded(h.vc.node(H.group)))
    }

    func testListShowsTheStoreThatConnectsLater() async throws {
        let engine = try await TestEngine.shared()
        let rig = Rig(engine: engine, workspace: try await engine.open("Demo"))
        let vc = CueListViewController(store: rig.store)
        XCTAssertEqual(vc.roots.count, 0)
        let ok = await rig.connect()
        XCTAssertTrue(ok)
        XCTAssertEqual(vc.roots.count, 3)
    }

    func testTreeThatDisagreesWithTheEngineResyncsFromTheStore() async throws {
        let h = try await H()
        // An upsert under a parent the list never held: the store would call this a gap; the list
        // must not crash or keep a half-applied tree. (The store ignores it by refusing the message.)
        let msg = try ServerMessage.decode(
            #"{"type":"model_changed","revision":\#(h.store.revision + 1),"upserts":[\#(try H.upsertJSON(h.cue("00000000-0000-0000-0000-0000000000f3", "Lost"), parent: "00000000-0000-0000-0000-0000000000ee", index: 0))],"deletes":[]}"#
        )
        XCTAssertEqual(h.store.receive(msg), .gap)
        XCTAssertEqual(h.vc.roots.map(\.id), [H.intro, H.fade, H.group])
    }

    // MARK: Selection

    func testSelectionSurvivesInsertAndDeleteAbove() async throws {
        let h = try await H()
        h.vc.select([H.group])
        try h.change(upserts: [try H.upsertJSON(h.cue("00000000-0000-0000-0000-0000000000f4", "Top"), index: 0)])
        XCTAssertEqual(h.vc.selectedIDs(), [H.group])
        try h.change(deletes: [H.intro])
        XCTAssertEqual(h.vc.selectedIDs(), [H.group])
    }

    func testSelectionSurvivesAMove() async throws {
        let h = try await H()
        h.vc.select([H.intro, H.group])
        let moved = TestSnapshots.cueJSON(
            id: H.fade.raw, number: nil, name: "", kind: .object(["type": .string("memo")]))
        try h.change(upserts: [try H.upsertJSON(moved, index: 0)])
        XCTAssertEqual(h.spy.moves, 1)
        XCTAssertEqual(Set(h.vc.selectedIDs()), [H.intro, H.group])
    }

    func testSelectionOfADeletedCueIsDropped() async throws {
        let h = try await H()
        h.vc.select([H.intro, H.fade])
        try h.change(deletes: [H.fade])
        XCTAssertEqual(h.vc.selectedIDs(), [H.intro])
    }

    // MARK: State icons (UI-04)

    /// Each state the list marks has its own drawing; a cue in its pre-wait or post-wait shows the running mark
    /// (QLab has no mark for a wait), its label still naming the wait, and a cue a Fade cue is fading shows it too.
    func testEveryStateHasALabelAndEachMarkedStateItsOwnDrawing() {
        var drawings = Set<String>()
        for state in WireCueState.allCases {
            let style = CueStateStyle.style(for: state)
            XCTAssertNotEqual(style.label, style.labelKey, "\(state) has no label string")
            XCTAssertFalse(style.label.isEmpty)
            if state == .idle {
                XCTAssertNil(style.icon)
                continue
            }
            let icon = try? XCTUnwrap(style.icon, "\(state)")
            XCTAssertEqual(icon?.resolvesToSymbol, true, "\(state)")
            XCTAssertNil(icon?.symbol, "\(state) is drawn, not a symbol")
            if state == .preWaiting || state == .postWaiting || state == .fading {
                XCTAssertEqual(icon, .stateRunning, "\(state) shows the running mark")
                continue
            }
            XCTAssertTrue(drawings.insert(icon?.drawing ?? "").inserted, "\(state) shares a drawing")
        }
        // A cue a Fade cue is fading reads as running (QLab 5 leaves its mark alone); every other
        // state has a label of its own.
        XCTAssertEqual(CueStateStyle.style(for: .fading).label, CueStateStyle.style(for: .running).label)
        XCTAssertEqual(
            Set(WireCueState.allCases.map { CueStateStyle.style(for: $0).label }).count,
            WireCueState.allCases.count - 1)
    }

    func testEveryBrokenReasonHasAString() {
        for reason in WireBrokenReason.allCases {
            XCTAssertNotEqual(ProblemText.reason(reason), "broken.\(reason.rawValue)", "\(reason)")
        }
        XCTAssertEqual(
            CueStateStyle.brokenDetail(reason: .deviceLost, problems: [], groupWarning: true, label: \.raw),
            loc("broken.device_lost"))
        XCTAssertEqual(
            CueStateStyle.brokenDetail(reason: nil, problems: [], groupWarning: true, label: \.raw),
            loc("cue.broken.group"))
        XCTAssertNil(CueStateStyle.brokenDetail(reason: nil, problems: [], groupWarning: false, label: \.raw))
    }

    func testStateCellsCarryIconLabelAndBrokenTooltip() async throws {
        let h = try await H()
        h.spy.expandItem(try XCTUnwrap(h.vc.node(H.group)))
        func icon(_ id: ModelID) throws -> NSImageView { try XCTUnwrap(h.cell("status", id)).images[1] }
        XCTAssertEqual(try icon(H.intro).accessibilityLabel(), loc("cue.state.running"))
        XCTAssertFalse(try icon(H.intro).isHidden)
        XCTAssertEqual(try icon(H.door).accessibilityLabel(), loc("cue.state.loaded"))
        XCTAssertEqual(try icon(H.rain).accessibilityLabel(), loc("cue.state.paused"))
        XCTAssertEqual(try icon(H.radio).accessibilityLabel(), loc("cue.state.broken"))
        // The tooltip names the cue first, then the state and the reason.
        XCTAssertEqual(
            try icon(H.radio).toolTip, "Cue 2.3 “Radio”\n\(loc("cue.state.broken")): \(loc("broken.device_lost"))")
        // Static problems break a cue even without a state entry (the fixture's fade cue).
        XCTAssertEqual(try icon(H.fade).accessibilityLabel(), loc("cue.state.broken"))
        // The tooltip reads as the Warnings list does: fields filled in, never a raw `{target}`.
        let tip = try XCTUnwrap(try icon(H.fade).toolTip)
        XCTAssertFalse(tip.contains("{"), tip)
        // Its target is in no workspace, so the words say it no longer exists: never the internal id.
        XCTAssertTrue(tip.contains(loc("problem.target_missing")), tip)
        XCTAssertFalse(tip.contains("00000000-0000-0000-0000-000000000063"), tip)
        // A problem type this build has no words for says so in plain words, never the wire type.
        let unknown = try ServerMessage.decode(
            #"{"type":"runtime","seq":1,"changes":[{"type":"problems","cue":"\#(H.fade)","problems":[{"type":"brand_new"}]}]}"#
        )
        guard case .runtime(_, let changes) = unknown, case .problems(_, let list) = changes.first else {
            return XCTFail("\(unknown)")
        }
        let raw = try XCTUnwrap(
            CueStateStyle.brokenDetail(reason: nil, problems: list, groupWarning: false, label: \.raw))
        XCTAssertEqual(raw, loc("problem.unknown"))
        XCTAssertFalse(raw.contains("brand_new"), raw)
        XCTAssertTrue(try XCTUnwrap(h.cell("status", H.group)).images[1].isHidden, "idle shows no icon")
    }

    /// A cue list with no cue says what belongs there and how to add one, only while it is empty.
    func testAnEmptyCueListShowsItsSentenceAndAddingACueHidesIt() async throws {
        let h = try await H(snapshot: TestSnapshots.show("Second"))
        let label = try XCTUnwrap(h.vc.emptyLabel)
        XCTAssertEqual(h.vc.roots.count, 0)
        XCTAssertFalse(label.isHidden)
        XCTAssertEqual(label.stringValue, loc("cuelist.empty"))
        let list = try XCTUnwrap(h.store.model?.cueLists.first?.id)
        let json = TestSnapshots.cueJSON(
            id: "00000000-0000-0000-0000-0000000000a1", number: nil, name: "First",
            kind: TestSnapshots.audioKind("media/x.wav"))
        try h.receive(
            #"{"type":"model_changed","revision":\#(h.store.revision + 1),"upserts":[{"type":"cue","list":"\#(list)","parent":null,"index":0,"cue":\#(try json.text())}],"deletes":[]}"#
        )
        XCTAssertEqual(h.vc.roots.count, 1)
        XCTAssertTrue(label.isHidden)
        try h.change(deletes: [ModelID("00000000-0000-0000-0000-0000000000a1")])
        XCTAssertFalse(label.isHidden, "the sentence is back when the last cue goes")
    }

    /// The words that name a cue in a sentence: number and name, either alone, and its kind when it has neither.
    func testACueIsNamedByNumberAndNameThenByKindWhenItHasNeither() async throws {
        let h = try await H()
        func cue(_ number: String?, _ name: String, kind: JSONValue = TestSnapshots.groupKind([])) throws -> Cue {
            try Cue(
                json: TestSnapshots.cueJSON(
                    id: "00000000-0000-0000-0000-0000000000b1", number: number, name: name, kind: kind))
        }
        func label(_ c: Cue) -> String { WarningRows.cueLabel(c, name: h.store.model?.listName(c) ?? "") }
        XCTAssertEqual(label(try cue("4", "Thunder")), "Cue 4 “Thunder”")
        XCTAssertEqual(label(try cue("4", "")), "Cue 4")
        XCTAssertEqual(label(try cue(nil, "Thunder")), "Cue “Thunder”")
        let bare = try cue(nil, "")
        let kind = CueKindStyle.kindLabel(bare.kindType)
        XCTAssertEqual(label(bare), String(format: loc("warning.cue.untitled"), kind))
        XCTAssertEqual(WarningRows.cueTitle(bare, name: ""), String(format: loc("warning.cue.untitled"), kind))
        // A file cue with no name of its own is shown by its file's name, as the list shows it.
        let file = try cue("7", "", kind: TestSnapshots.audioKind("media/x.wav"))
        XCTAssertEqual(label(file), "Cue 7 “x.wav”")
    }

    func testPreviewingRowHasItsOwnLabelledMark() async throws {
        let h = try await H()
        func mark() throws -> NSImageView { try XCTUnwrap(h.cell("status", H.intro)).images[2] }
        XCTAssertTrue(try mark().isHidden)
        try h.runtime(#"{"type":"preview","cue":"\#(H.intro)","active":true}"#)
        XCTAssertFalse(try mark().isHidden)
        XCTAssertEqual(try mark().accessibilityLabel(), loc("cue.previewing"))
        XCTAssertEqual(
            try XCTUnwrap(h.cell("status", H.intro)).images[1].accessibilityLabel(), loc("cue.state.running"),
            "the show state is still shown beside it")
        try h.runtime(#"{"type":"preview","cue":"\#(H.intro)","active":false}"#)
        XCTAssertTrue(try mark().isHidden)
    }

    func testRuntimeStateChangeReloadsOnlyThatRow() async throws {
        let h = try await H()
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.group)","state":"running"}"#)
        XCTAssertEqual(h.spy.rowsReloaded, 1)
        XCTAssertEqual(h.spy.wholeReloads, 0)
        XCTAssertEqual(h.spy.rowReloads.first?.rows, IndexSet(integer: h.spy.row(forItem: h.vc.node(H.group))))
        XCTAssertEqual(
            try XCTUnwrap(h.cell("status", H.group)).images[1].accessibilityLabel(), loc("cue.state.running"))
        // A cue the list does not hold (another list's) costs nothing.
        h.spy.resetCounts()
        try h.runtime(#"{"type":"cue_state","cue":"nope","state":"running"}"#)
        XCTAssertEqual(h.spy.rowReloads.count, 0)
    }

    func testRuntimeChangeOnACollapsedChildReloadsNothingVisible() async throws {
        let h = try await H()
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.rain)","state":"running"}"#)
        XCTAssertEqual(h.spy.rowsReloaded, 0)
        h.spy.expandItem(try XCTUnwrap(h.vc.node(H.group)))
        XCTAssertEqual(try XCTUnwrap(h.cell("status", H.rain)).images[1].accessibilityLabel(), loc("cue.state.running"))
    }

    // MARK: Playhead

    func testPlayheadRowIsMarkedAndMovesWithoutAReload() async throws {
        let h = try await H()
        XCTAssertTrue(h.vc.isPlayheadRow(H.fade))
        let row = try XCTUnwrap(h.spy.rowView(atRow: 1, makeIfNecessary: true) as? CueRowView)
        XCTAssertTrue(row.isPlayhead)
        let fadeStatus = try XCTUnwrap(h.cell("status", H.fade))
        XCTAssertEqual(fadeStatus.images[0].accessibilityLabel(), loc("cue.playhead"))
        let introStatus = try XCTUnwrap(h.cell("status", H.intro))
        let introName = try XCTUnwrap(h.cell("name", H.intro)).label.stringValue
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.fade)","state":"broken"}"#)
        h.spy.resetCounts()
        try h.runtime(#"{"type":"playhead","list":"\#(H.list)","cue":"\#(H.intro)"}"#)
        XCTAssertTrue(h.vc.isPlayheadRow(H.intro))
        XCTAssertFalse(row.isPlayhead)
        // The two rows' cells are filled where they stand: no row reload, which would rebuild the key-view loop.
        XCTAssertEqual(h.spy.rowsReloaded, 0)
        XCTAssertEqual(h.spy.wholeReloads, 0)
        XCTAssertTrue(try XCTUnwrap(h.cell("status", H.fade)) === fadeStatus, "the same cell, filled again")
        XCTAssertTrue(fadeStatus.images[0].isHidden)
        XCTAssertEqual(fadeStatus.images[1].accessibilityLabel(), loc("cue.state.broken"), "its state mark stays")
        XCTAssertFalse(fadeStatus.images[4].isHidden, "and its type icon")
        XCTAssertEqual(introStatus.images[0].accessibilityLabel(), loc("cue.playhead"))
        XCTAssertFalse(introStatus.images[0].isHidden)
        XCTAssertEqual(try XCTUnwrap(h.cell("name", H.intro)).label.stringValue, introName, "the other cells unchanged")
        let introRowIndex = h.spy.row(forItem: h.vc.node(H.intro))
        let introRow = try XCTUnwrap(h.spy.rowView(atRow: introRowIndex, makeIfNecessary: true))
        XCTAssertTrue(try XCTUnwrap(introRow as? CueRowView).isPlayhead)
    }

    /// Flow (#698): a closed group whose child holds the playhead shows no small playhead on its row, as QLab.
    func testAClosedGroupWhoseChildHoldsThePlayheadShowsNoSmallPlayhead() async throws {
        let h = try await H()
        try h.runtime(#"{"type":"playhead","list":"\#(H.list)","cue":"\#(H.rain)"}"#)
        XCTAssertFalse(h.vc.isPlayheadRow(H.group))
        XCTAssertTrue(try XCTUnwrap(h.cell("status", H.group)).images[0].isHidden, "no mark on the closed group")
        let row = try XCTUnwrap(h.spy.rowView(atRow: h.spy.row(forItem: h.vc.node(H.group)), makeIfNecessary: true))
        XCTAssertFalse(try XCTUnwrap(row as? CueRowView).isPlayhead, "and no pointer")
        // The child itself is the playhead row once the group opens.
        h.spy.expandItem(try XCTUnwrap(h.vc.node(H.group)))
        XCTAssertEqual(try XCTUnwrap(h.cell("status", H.rain)).images[0].accessibilityLabel(), loc("cue.playhead"))
        XCTAssertTrue(try XCTUnwrap(h.cell("status", H.group)).images[0].isHidden, "the open group has none either")
    }

    func testPlayheadPastTheEndMarksNothing() async throws {
        let h = try await H()
        try h.runtime(#"{"type":"playhead","list":"\#(H.list)","cue":null}"#)
        XCTAssertFalse(h.vc.isPlayheadRow(H.fade))
        for id in [H.intro, H.fade, H.group] {
            XCTAssertTrue(try XCTUnwrap(h.cell("status", id)).images[0].isHidden, "\(id)")
        }
    }

    private func sentPlayheads(_ h: H) -> [ModelID?] {
        h.rig.wire.sent.compactMap {
            if case .transport(_, .setPlayhead(_, let cue)) = $0 { return cue }
            return nil
        }
    }

    /// The demo show on the real engine, the list's wire recorded from here on.
    private func live() async throws -> H {
        let h = try await H(rig: try await Rig.open())
        h.rig.wire.forgetSent()
        return h
    }

    /// Another client of the same workspace (an OSC peer, another Mac) moves the list's playhead.
    /// The list has heard it on return (unless its results are held: then it is on its way).
    private func moveElsewhere(_ h: H, to cue: ModelID?) async throws {
        let other = Rig(engine: h.rig.testEngine, workspace: h.rig.doc)
        guard await other.connect(),
            case .success = await other.store.transport(.setPlayhead(list: ModelID(H.list), cue: cue))
        else { return XCTFail("set_playhead elsewhere") }
        other.client.stop()
        if !h.rig.wire.holdResults { await h.rig.sync() }
    }

    private func playhead(_ h: H) -> ModelID? { h.store.playheads[ModelID(H.list)] }
    /// The playhead as the engine last reported it (the list shows a click's head ahead of it while the click is unanswered).
    private func engineHead(_ h: H) -> ModelID? { h.store.engineHeads[ModelID(H.list)] }

    /// #496: GO on a group that was the last cue moved the playhead past the end of the list while
    /// the group's row stayed highlighted and in the inspector, so a mode change there and Space
    /// fired nothing, and clicking the highlighted row changed nothing. The selection now follows
    /// the playhead: past the end nothing is selected (the inspector shows no cue), and the click
    /// that selects the group again puts the playhead back on it.
    func testAPlayheadPastTheEndClearsTheSelectionAndTheNextClickSetsItAgain() async throws {
        let h = try await live()
        var shown: [[ModelID]] = []
        h.vc.onSelectionChange = { shown.append($0) }
        h.vc.selectAsUser([H.group])
        await assertEventually { self.engineHead(h) == H.group }
        try await moveElsewhere(h, to: nil)
        await assertEventually { self.playhead(h) == nil }
        XCTAssertEqual(h.vc.selectedIDs(), [])
        XCTAssertEqual(shown.last, [], "the inspector shows no cue")
        h.vc.selectAsUser([H.group])
        await assertEventually { self.engineHead(h) == H.group }
        XCTAssertEqual(sentPlayheads(h), [H.group, H.group])
    }

    /// The engine moving the playhead (GO, a Go To cue, OSC) moves the selection to the cue standing
    /// by, opening a collapsed group to show it; the inspector follows and nothing is sent back.
    func testTheSelectionFollowsAPlayheadTheEngineMoves() async throws {
        let h = try await live()
        var shown: [[ModelID]] = []
        h.vc.onSelectionChange = { shown.append($0) }
        try await moveElsewhere(h, to: H.rain)
        await assertEventually { h.vc.selectedIDs() == [H.rain] }
        XCTAssertTrue(h.spy.isItemExpanded(h.vc.node(H.group)))
        XCTAssertEqual(shown.last, [H.rain])
        try await moveElsewhere(h, to: H.intro)
        await assertEventually { h.vc.selectedIDs() == [H.intro] }
        await settle()
        XCTAssertEqual(sentPlayheads(h), [], "a followed selection sends no set_playhead")
    }

    /// A group inside a group, both closed: the playhead moving to the cue inside (a GO during a
    /// show) opens the outer group first, then the inner one, so the cue is selected and in view;
    /// a reveal of it (a jump to a target) does the same without moving the playhead. Expanding
    /// the inner group first leaves it closed and the selection empty.
    func testAPlayheadInsideTwoClosedGroupsOpensBothAndSelectsTheCue() async throws {
        let h = try await live()
        func cue(_ id: String, _ kind: JSONValue) -> JSONValue {
            var c = TestSnapshots.cueJSON(id: id, number: nil, name: id, kind: kind)
            c.set("triggers", .object(["hotkey": .null, "osc": .null]))
            c.set("second_trigger", .string("nothing"))
            c.set("second_trigger_on_release", .bool(false))
            return c
        }
        let (a, b, c): (ModelID, ModelID, ModelID) = (
            "00000000-0000-0000-0000-0000000000e1", "00000000-0000-0000-0000-0000000000e2",
            "00000000-0000-0000-0000-0000000000e3"
        )
        let inner = cue(b.raw, TestSnapshots.groupKind([cue(c.raw, TestSnapshots.audioKind("media/a.wav"))]))
        guard
            case .success = await h.store.send(
                command: .addCue(
                    cue(a.raw, TestSnapshots.groupKind([inner])), list: ModelID(H.list), parent: nil, index: 0))
        else { return XCTFail("add") }
        await assertEventually { h.vc.node(c) != nil }
        h.spy.collapseItem(h.vc.node(b))
        h.spy.collapseItem(h.vc.node(a))
        var shown: [[ModelID]] = []
        h.vc.onSelectionChange = { shown.append($0) }

        func assertShown(_ line: UInt = #line) {
            XCTAssertEqual(h.vc.selectedIDs(), [c], line: line)
            XCTAssertTrue(h.spy.isItemExpanded(h.vc.node(a)), line: line)
            XCTAssertTrue(h.spy.isItemExpanded(h.vc.node(b)), line: line)
            let row = h.spy.row(forItem: h.vc.node(c))
            XCTAssertTrue(row >= 0 && h.spy.rows(in: h.spy.visibleRect).contains(row), line: line)
        }
        try await moveElsewhere(h, to: c)
        await assertEventually { h.vc.selectedIDs() == [c] }
        assertShown()
        XCTAssertEqual(shown.last, [c])
        await settle()
        XCTAssertEqual(sentPlayheads(h), [], "a followed selection sends no set_playhead")
        XCTAssertEqual(playhead(h), c)

        // The reveal path (a jump to a target) with both closed again; the playhead stays.
        try await moveElsewhere(h, to: H.intro)
        await assertEventually { h.vc.selectedIDs() == [H.intro] }
        h.spy.collapseItem(h.vc.node(b))
        h.spy.collapseItem(h.vc.node(a))
        h.vc.reveal(c)
        assertShown()
        await settle()
        XCTAssertEqual(playhead(h), H.intro)
        XCTAssertEqual(sentPlayheads(h), [])
    }

    /// Only this list's own playhead moves the selection, and only when it changes: a group the
    /// operator closed stays closed when another list's playhead moves.
    func testAnotherListsPlayheadLeavesAClosedGroupClosed() async throws {
        let h = try await live()
        try await moveElsewhere(h, to: H.rain)
        await assertEventually { h.vc.selectedIDs() == [H.rain] }
        let group = try XCTUnwrap(h.vc.node(H.group))
        h.spy.collapseItem(group)
        let other: ModelID = "00000000-0000-0000-0000-0000000000c1"
        let cue: ModelID = "00000000-0000-0000-0000-0000000000c2"
        var memo = try XCTUnwrap(NewCueKind.memo.cueJSON(id: cue, patch: nil))
        memo.set("name", .string("Elsewhere"))
        guard
            let add = Command.transaction([
                .addCueList(id: other, name: "Other", index: 1), .addCue(memo, list: other, parent: nil, index: 0),
            ]),
            case .success = await h.store.send(command: add),
            case .success = await h.store.transport(.setPlayhead(list: other, cue: cue)),
            case .success = await h.store.transport(.setPlayhead(list: other, cue: nil))
        else { return XCTFail("other list") }
        await h.rig.sync()
        XCTAssertFalse(h.spy.isItemExpanded(group), "still closed")
        XCTAssertEqual(h.vc.selectedIDs(), [], "the closed group hides the selected cue")
    }

    /// Several cues selected by hand hold the playhead's cue: its echo leaves them selected.
    func testTheEchoOfAPlayheadInsideASelectionKeepsTheSelection() async throws {
        let h = try await live()
        h.vc.selectAsUser([H.intro, H.fade])
        await assertEventually { self.playhead(h) == H.fade }
        await settle()
        XCTAssertEqual(h.vc.selectedIDs(), [H.intro, H.fade])
    }

    /// Two quick clicks: the echo of the first, arriving while the second is unanswered, must not
    /// pull the selection back; once all are answered the selection stays on the last click.
    func testAStaleEchoDoesNotPullTheSelectionBack() async throws {
        let h = try await live()
        h.rig.wire.holdResults = true
        h.vc.selectAsUser([H.fade])
        h.vc.selectAsUser([H.group])
        await assertEventually("both echoes are in, neither answer") { self.engineHead(h) == H.group }
        XCTAssertEqual(h.vc.selectedIDs(), [H.group])
        XCTAssertEqual(sentPlayheads(h), [H.fade, H.group])
        h.rig.wire.holdResults = false
        h.rig.wire.releaseResults()
        await h.rig.sync()
        await settle()
        XCTAssertEqual(h.vc.selectedIDs(), [H.group])
    }

    /// A click and a GO straight after it: the GO's playhead move arrives before the click's answer
    /// and is followed once the click is answered.
    func testAPlayheadMovedOnBeforeTheClickIsAnsweredIsFollowed() async throws {
        let h = try await live()
        h.rig.wire.holdResults = true
        h.vc.selectAsUser([H.fade])
        await assertEventually { self.playhead(h) == H.fade }
        try await moveElsewhere(h, to: H.group)
        await assertEventually { self.engineHead(h) == H.group }
        XCTAssertEqual(h.vc.selectedIDs(), [H.fade], "the click is not answered yet")
        h.rig.wire.holdResults = false
        h.rig.wire.releaseResults()
        await assertEventually { h.vc.selectedIDs() == [H.group] }
    }

    /// The playhead on the group, a click on Intro and Space straight after it: Intro's echo and the
    /// GO's move back onto the group both arrive before the click is answered. The selection ends
    /// on the group, where the playhead and the standby display are.
    func testAGoBackOntoThePlayheadBeforeTheClickWasAnsweredIsFollowed() async throws {
        let h = try await live()
        guard case .success = await h.store.send(command: .removeCue(H.fade)) else { return XCTFail("remove") }
        h.vc.selectAsUser([H.group])
        await assertEventually { self.playhead(h) == H.group }
        await h.rig.sync()
        h.rig.wire.holdResults = true
        h.vc.selectAsUser([H.intro])
        let go = Task { await h.store.go(list: ModelID(H.list)) }
        try await h.rig.testEngine.advance(seconds: 0.05)
        await assertEventually("Intro ran and the group stands by") {
            h.store.cueStates[H.intro]?.state == .running && self.engineHead(h) == H.group
        }
        XCTAssertEqual(h.vc.selectedIDs(), [H.intro], "the click is not answered yet")
        h.rig.wire.holdResults = false
        h.rig.wire.releaseResults()
        _ = await go.value
        await assertEventually { h.vc.selectedIDs() == [H.group] }
    }

    /// The highlighted row clicked again while the playhead is elsewhere (it was moved while text
    /// was typed) puts the playhead back on it.
    func testClickingTheHighlightedRowPutsThePlayheadBackOnIt() async throws {
        let h = try await live()
        h.vc.selectAsUser([H.intro])
        await assertEventually { self.playhead(h) == H.intro }
        await settle()
        // A playhead the selection did not follow (a hold), here set without the list hearing it.
        h.vc.sub = nil
        try await moveElsewhere(h, to: H.group)
        XCTAssertEqual(h.vc.selectedIDs(), [H.intro])
        h.vc.rowClicked(h.spy.row(forItem: h.vc.node(H.intro)))
        await assertEventually { self.playhead(h) == H.intro }
        XCTAssertEqual(sentPlayheads(h).last, H.intro)
    }

    /// A `set_playhead` the engine would not act on leaves no echo to clear what was last sent: the
    /// next click on that row must send again. Here the cue was deleted elsewhere, the list has not
    /// heard (its row is still there, as in the moment before the news arrives), and it comes back.
    func testAClickAfterARefusedPlayheadMoveStillMovesThePlayhead() async throws {
        let h = try await live()
        h.vc.sub = nil
        let other = Rig(engine: h.rig.testEngine, workspace: h.rig.doc)
        guard await other.connect(), let remove = Command.transaction([.removeCue(H.fade)]),
            case .success = await other.store.send(command: remove)
        else { return XCTFail("delete elsewhere") }
        h.vc.selectAsUser([H.fade])
        await assertEventually("sent and refused") { self.sentPlayheads(h) == [H.fade] }
        await h.rig.sync()
        await settle()
        guard case .success = await other.store.undo() else { return XCTFail("undo elsewhere") }
        other.client.stop()
        await h.rig.sync()
        XCTAssertNotEqual(playhead(h), H.fade)
        h.vc.rowClicked(h.spy.row(forItem: h.vc.node(H.fade)))
        await assertEventually("the click moved it") { self.playhead(h) == H.fade }
    }

    /// A, B, A within a round trip: the echo of A arriving before the second click must not make
    /// that click look like a repeat, or the engine ends on B with the highlight on A.
    func testClickingBackWithinARoundTripEndsOnThatCue() async throws {
        let h = try await live()
        h.vc.sub = nil
        h.rig.wire.holdResults = true
        h.vc.selectAsUser([H.fade])
        await assertEventually { self.engineHead(h) == H.fade }
        h.vc.selectAsUser([H.group])
        XCTAssertEqual(engineHead(h), H.fade, "the second click's echo is not in yet")
        h.vc.handle(.runtime(cues: [], playheads: [ModelID(H.list)]))
        h.vc.selectAsUser([H.fade])
        await assertEventually("all three went out") { self.sentPlayheads(h).count == 3 }
        // The engine's order: each echo comes before its answer, so with all three answers held the engine
        // has taken all three moves (the list's own click shows ahead, so a store change is no echo count).
        await assertEventually("the engine took all three") {
            h.rig.wire.heldResults { if case .transport(_, .setPlayhead) = $0 { return true } else { return false } }
                == 3
        }
        await assertEventually { self.engineHead(h) == H.fade }
        h.rig.wire.holdResults = false
        h.rig.wire.releaseResults()
        await assertEventually { self.playhead(h) == H.fade }
        await h.rig.sync()
        XCTAssertEqual(playhead(h), H.fade)
        XCTAssertEqual(h.vc.selectedIDs(), [H.fade])
    }

    /// A playhead inside a collapsed group has no row: Move Playhead Next / Previous steps from the
    /// group's row, not from the top or bottom of the list (the next GO would fire the first cue).
    func testMovePlayheadFromInsideACollapsedGroupStepsFromTheGroup() async throws {
        let h = try await H(rig: try await Rig.open())
        let playhead = { h.store.playheads[ModelID(H.list)] }
        guard case .success = await h.store.transport(.setPlayhead(list: ModelID(H.list), cue: H.rain)) else {
            return XCTFail("set_playhead")
        }
        await assertEventually { playhead() == H.rain }
        // The selection following the playhead opened the group; the operator closes it again.
        h.spy.collapseItem(try XCTUnwrap(h.vc.node(H.group)))
        let rows = h.visibleIDs()
        let at = try XCTUnwrap(rows.firstIndex(of: H.group))
        XCTAssertFalse(rows.contains(H.rain), "collapsed")
        XCTAssertEqual(at, rows.count - 1, "the group is the last row")
        // Past the end of the list there is no row: the playhead stays where it is, never wrapping
        // to the top (the next GO would fire the first cue).
        h.vc.movePlayhead(by: 1)
        await h.rig.sync()
        XCTAssertEqual(playhead(), H.rain)
        // Up goes to the group's neighbour, not to the row above the playhead's hidden one.
        h.vc.movePlayhead(by: -1)
        await assertEventually { playhead() == rows[at - 1] }
    }

    func testMenuDialogAnswersSelectMovePlayheadOrNameTheProblem() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        let list = wc.cueList
        let target = try XCTUnwrap(list.roots.last { $0.cue.number != nil })
        let number = try XCTUnwrap(target.cue.number)
        XCTAssertNil(wc.applyCueNumber(number, movePlayhead: false))
        XCTAssertEqual(list.selectedIDs(), [target.id], "Select Cue selects it")
        XCTAssertNil(wc.applyCueNumber(number, movePlayhead: true))
        await assertEventually("the engine moved the playhead") {
            rig.store.playheads[ModelID(H.list)] == target.id
        }
        XCTAssertEqual(
            wc.applyCueNumber("no-such", movePlayhead: true), String(format: loc("cue.prompt.notFound"), "no-such"))
        XCTAssertEqual(
            wc.applyCueNumber("no-such", movePlayhead: false), String(format: loc("cue.prompt.notFound"), "no-such"))
        // Load to Time: a bad time is a notice and no action; a negative one counts back from the end.
        var loads: [TransportAction] = []
        wc.onCueAction = { loads.append($0) }
        for bad in ["", "abc", "--5", "-1:75", "1:75"] {
            XCTAssertEqual(wc.applyLoadTime(bad, to: target.id), loc("cue.prompt.badTime"), bad)
        }
        XCTAssertEqual(loads, [], "nothing is done for a bad time")
        XCTAssertNil(wc.applyLoadTime("1:02.5", to: target.id))
        XCTAssertEqual(loads, [.load(cue: target.id, at: 62.5)])
        XCTAssertNil(wc.applyLoadTime("-10", to: target.id))
        XCTAssertEqual(loads.last, .load(cue: target.id, at: -10))
    }

    // MARK: Progress

    func testProgressTouchesOnlyTheRunningRowsDurationCell() async throws {
        let h = try await H()
        try h.receive(#"{"type":"progress","items":[{"cue":"\#(H.intro)","elapsed":2.5,"remaining":7.5}]}"#)
        XCTAssertEqual(h.spy.rowReloads.count, 1)
        let reload = try XCTUnwrap(h.spy.rowReloads.first)
        XCTAssertEqual(reload.rows, IndexSet(integer: 0))
        XCTAssertEqual(reload.columns.map { h.spy.tableColumns[$0].identifier.rawValue }, ["duration"])
        XCTAssertEqual(h.spy.wholeReloads, 0)
        // The cell counts the time gone while the cue runs.
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "00:02.50")
        // Next tick: the same row again; when it ends, that row once more.
        h.spy.resetCounts()
        try h.receive(#"{"type":"progress","items":[{"cue":"\#(H.intro)","elapsed":3.0,"remaining":null}]}"#)
        XCTAssertEqual(h.spy.rowsReloaded, 1)
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "00:03.00")
        h.spy.resetCounts()
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"idle"}"#)
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "02:00.00")
        XCTAssertEqual(h.spy.wholeReloads, 0)
    }

    /// A cue on its way out has the moving dots as its state mark (the state image keeps its label and tooltip);
    /// running, fading (a Fade cue moving its levels) and idle cues show their still marks and no dots.
    func testAStoppingCueShowsMovingDotsInItsStateSlot() async throws {
        let h = try await H()
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"running"}"#)
        let cell = try XCTUnwrap(h.cell("status", H.intro))
        XCTAssertTrue(cell.fadingDots.isHidden, "running: the still mark")
        XCTAssertNotNil(cell.images[1].image)
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"fading"}"#)
        let moved = try XCTUnwrap(h.cell("status", H.intro))
        XCTAssertTrue(moved.fadingDots.isHidden, "a Fade cue moving it: still playing")
        XCTAssertEqual(moved.images[1].accessibilityLabel(), loc("cue.state.running"))
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"stopping"}"#)
        let fading = try XCTUnwrap(h.cell("status", H.intro))
        XCTAssertFalse(fading.fadingDots.isHidden, "fading: the dots")
        XCTAssertNil(fading.images[1].image, "the still glyph is not under them")
        fading.backgroundStyle = .emphasized
        XCTAssertNil(fading.images[1].image, "a selected row's tint does not bring it back")
        fading.backgroundStyle = .normal
        XCTAssertEqual(fading.images[1].accessibilityLabel(), loc("cue.state.stopping"), "the label stays")
        XCTAssertEqual(fading.fadingDots.colour, NSColor.labelColor, "the dots are white (the text colour), not yellow")
        // Hovering the dots shows the state's tooltip: the dots let the pointer through to the image view.
        fading.frame = NSRect(x: 0, y: 0, width: 60, height: 24)
        fading.layoutSubtreeIfNeeded()
        let centre = NSPoint(x: fading.fadingDots.frame.midX, y: fading.fadingDots.frame.midY)
        XCTAssertNil(fading.fadingDots.hitTest(centre), "the dots take no hit")
        XCTAssertNotNil(fading.images[1].toolTip, "the state image holds the tooltip")
        XCTAssertTrue(fading.hitTest(centre) === fading.images[1], "the pointer over the dots is over the state image")
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"idle"}"#)
        let idle = try XCTUnwrap(h.cell("status", H.intro))
        XCTAssertTrue(idle.fadingDots.isHidden, "idle: no dots")
        XCTAssertEqual(idle.images[1].alphaValue, 1)
    }

    /// The brightness sweeps round the cluster: a dot is brightest when the sweep reaches it and
    /// fades behind it, never fully out.
    func testTheFadingDotsBrightnessSweepsRound() {
        let p = PulsingDots.period
        XCTAssertEqual(PulsingDots.alpha(angle: 0, at: 0), 1, accuracy: 0.001, "the sweep starts at angle 0")
        XCTAssertEqual(
            PulsingDots.alpha(angle: -.pi / 2, at: p / 4), 1, accuracy: 0.001, "a quarter period on: clockwise")
        XCTAssertLessThan(PulsingDots.alpha(angle: -.pi / 2, at: 0), 0.5, "a dot the sweep has not reached is dim")
        XCTAssertGreaterThan(
            PulsingDots.alpha(angle: .pi / 4, at: p / 4), PulsingDots.alpha(angle: -.pi, at: p / 4),
            "the dots just passed are brighter than those it comes to next")
        let low = (0..<120).map { PulsingDots.alpha(angle: 0, at: Double($0) / 100) }.min() ?? 0
        XCTAssertGreaterThanOrEqual(low, PulsingDots.dimAlpha - 0.001, "never fully out")
    }

    /// A running cue's Duration cell is outlined in green over its whole width, so a playing cue is easy to
    /// see, and filled up to its progress; with no run nothing is drawn.
    func testDurationCellOfARunningCueIsOutlinedInGreenUnderTheFill() throws {
        func pixel(_ view: ProgressFillView, x: Int, y: Int = 12) -> NSColor? {
            view.frame = NSRect(x: 0, y: 0, width: 120, height: 24)
            guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return nil }
            view.cacheDisplay(in: view.bounds, to: rep)
            return rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB)
        }
        func isGreen(_ c: NSColor?) -> Bool {
            guard let c else { return false }
            return c.alphaComponent > 0.5 && c.greenComponent > c.redComponent + 0.2
                && c.greenComponent > c.blueComponent
        }
        let bar = ProgressFillView()
        for fraction in [0, 0.25] {
            bar.progress = (fraction, .systemGreen)
            XCTAssertTrue(
                (114...119).contains { isGreen(pixel(bar, x: $0)) },
                "the right end of the cell is outlined green at \(fraction)")
            XCTAssertTrue(
                (0...4).contains { isGreen(pixel(bar, x: 60, y: $0)) },
                "and its bottom edge past the fill at \(fraction)")
        }
        let fill = try XCTUnwrap(pixel(bar, x: 10))
        XCTAssertGreaterThan(fill.alphaComponent, 0.15, "the fill is drawn")
        let inside = try XCTUnwrap(pixel(bar, x: 60))
        XCTAssertEqual(inside.alphaComponent, 0, accuracy: 0.01, "inside the outline, past the fill: clear")
        bar.progress = nil
        let none = (114...119).compactMap { pixel(bar, x: $0)?.alphaComponent }.max() ?? 1
        XCTAssertEqual(none, 0, accuracy: 0.01, "no run: nothing drawn")
    }

    /// A panicked cue's voice is still reported while it fades out, after the cue itself has ended:
    /// the cell must read the duration again, not stay on the last time counted.
    func testProgressReportedForACueThatHasEndedIsNotShown() async throws {
        let h = try await H()
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"running"}"#)
        try h.receive(#"{"type":"progress","items":[{"cue":"\#(H.intro)","elapsed":2.5,"remaining":7.5}]}"#)
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "00:02.50")
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"idle"}"#)
        try h.receive(#"{"type":"progress","items":[{"cue":"\#(H.intro)","elapsed":2.8,"remaining":7.2}]}"#)
        XCTAssertNil(h.vc.store.progress[H.intro])
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "02:00.00", "the duration again")
        XCTAssertNil(h.cell("duration", H.intro)?.progress.progress, "and no bar")
    }

    /// A Wait cue's post-wait is its duration (QLab 5, manual p. 688): while it runs the Post-Wait
    /// cell counts with the action in every continue mode, auto-follow included (no post-wait
    /// timer comes from the engine then).
    func testARunningWaitCuesPostWaitCountsWithItsActionInEveryContinueMode() async throws {
        let wait = DurationEditingTests.wait
        for mode in ["auto_follow", "auto_continue", "do_not_continue"] {
            var s = try DurationEditingTests.snapshot()
            var lists = s["workspace"]?["cue_lists"]?.arrayValue ?? []
            var cues = lists[0]["cues"]?.arrayValue ?? []
            for i in cues.indices where cues[i]["id"]?.stringValue == wait.raw {
                cues[i].set("continue_mode", .string(mode))
            }
            lists[0].set("cues", .array(cues))
            s["workspace"]?.set("cue_lists", .array(lists))
            let h = try await H(snapshot: s)
            XCTAssertEqual(h.cell("postWait", wait)?.label.stringValue, "00:02.00", mode)
            try h.runtime(#"{"type":"cue_state","cue":"\#(wait)","state":"running"}"#)
            try h.receive(#"{"type":"progress","items":[{"cue":"\#(wait)","elapsed":0.5,"remaining":1.5}]}"#)
            XCTAssertEqual(h.cell("duration", wait)?.label.stringValue, "00:00.50", mode)
            XCTAssertEqual(h.cell("postWait", wait)?.label.stringValue, "00:00.50", mode)
            try h.runtime(#"{"type":"cue_state","cue":"\#(wait)","state":"idle"}"#)
            XCTAssertEqual(h.cell("postWait", wait)?.label.stringValue, "00:02.00", mode)
        }
    }

    /// A pre-wait or post-wait in progress counts in its own column, touching only those cells; it
    /// ends with the run.
    func testWaitsCountInTheirColumns() async throws {
        let h = try await H()
        h.spy.resetCounts()
        let waits = #"[{"cue":"\#(H.intro)","wait":"pre_wait","elapsed":0.5,"remaining":1.5}]"#
        try h.receive(#"{"type":"progress","items":[],"waits":\#(waits)}"#)
        let reload = try XCTUnwrap(h.spy.rowReloads.first)
        XCTAssertEqual(
            reload.columns.map { h.spy.tableColumns[$0].identifier.rawValue }, ["preWait", "postWait"])
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.stringValue, "00:00.50")
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"idle"}"#)
        XCTAssertNil(h.vc.store.waits[H.intro])
        XCTAssertEqual(
            h.cell("preWait", H.intro)?.label.stringValue,
            CueTime.running(h.vc.store.model?.cue(H.intro)?.raw["pre_wait"]?.doubleValue ?? 0))
    }

    // MARK: Playhead marker across model changes

    /// The playhead cue moved out of a closed group, and another moved into it: the group's row never shows a
    /// playhead mark, and the moved-out cue's own row has the playhead.
    func testAPlayheadCueMovedOutOfOrIntoAClosedGroupNeverMarksTheGroup() async throws {
        let h = try await H()
        try h.runtime(#"{"type":"playhead","list":"\#(H.list)","cue":"\#(H.rain)"}"#)
        try h.change(upserts: [try H.upsertJSON(h.cue(H.rain.raw, "Rain"), index: 0)], deletes: [H.rain])
        XCTAssertTrue(try XCTUnwrap(h.cell("status", H.group)).images[0].isHidden)
        XCTAssertEqual(try XCTUnwrap(h.cell("status", H.rain)).images[0].accessibilityLabel(), loc("cue.playhead"))
        try h.runtime(#"{"type":"playhead","list":"\#(H.list)","cue":"\#(H.intro)"}"#)
        try h.change(
            upserts: [try H.upsertJSON(h.cue(H.intro.raw, "Intro"), parent: H.group, index: 0)], deletes: [H.intro])
        XCTAssertTrue(try XCTUnwrap(h.cell("status", H.group)).images[0].isHidden)
    }

    // MARK: Outline equals the store after any sequence of changes

    private func assertOutlineMatchesStore(_ h: CueListHarness, _ step: String) throws {
        let model = try XCTUnwrap(h.store.model?.cueLists.first)
        func walk(_ nodes: [CueNode], _ cues: [Cue], _ parent: CueNode?) {
            XCTAssertEqual(nodes.map(\.id), cues.map(\.id), step)
            for (n, c) in zip(nodes, cues) {
                XCTAssertTrue(n.parent === parent, "\(step): parent of \(n.id)")
                XCTAssertTrue(h.vc.node(n.id) === n, "\(step): index of \(n.id)")
                walk(n.children, c.children, n)
            }
        }
        walk(h.vc.roots, model.cues, nil)
        func all(_ nodes: [CueNode]) -> [ModelID] { nodes.flatMap { [$0.id] + all($0.children) } }
        XCTAssertEqual(h.vc.nodeCount, all(h.vc.roots).count, step)
        var shown: [ModelID] = []
        func flat(_ nodes: [CueNode]) {
            for n in nodes {
                shown.append(n.id)
                if n.isGroup && h.spy.isItemExpanded(n) { flat(n.children) }
            }
        }
        flat(h.vc.roots)
        XCTAssertEqual(h.visibleIDs(), shown, step)
        let fresh = CueListViewController(store: h.store)
        XCTAssertEqual(all(fresh.roots), all(h.vc.roots), "\(step): fresh reload")
    }

    func testSequencesOfChangesLeaveTheOutlineEqualToTheStore() async throws {
        let h = try await H(collapsed: false)
        func id(_ n: Int) -> String { String(format: "00000000-0000-0000-0000-0000000001%02d", n) }
        func group(_ n: Int, _ kids: [JSONValue] = []) -> JSONValue {
            TestSnapshots.cueJSON(id: id(n), number: nil, name: "G\(n)", kind: TestSnapshots.groupKind(kids))
        }
        func index(of cue: String) -> Int {
            h.store.model?.cueLists.first?.cues.firstIndex { $0.id.raw == cue } ?? 0
        }
        func up(_ cue: JSONValue, _ parent: String? = nil, _ at: Int) throws -> String {
            try H.upsertJSON(cue, parent: parent.map { ModelID($0) }, index: at)
        }
        try assertOutlineMatchesStore(h, "start")
        // 1. out of a group to the top
        try h.change(upserts: [try up(h.cue(H.rain.raw, "Rain"), nil, 0)], deletes: [H.rain])
        try assertOutlineMatchesStore(h, "move out")
        // 2. a new empty group; 3. between groups
        try h.change(upserts: [try up(group(1), nil, 2)])
        try assertOutlineMatchesStore(h, "new group")
        try h.change(upserts: [try up(h.cue(H.door.raw, "Door"), id(1), 0)], deletes: [H.door])
        try assertOutlineMatchesStore(h, "between groups")
        // 4. nested group with a child
        try h.change(upserts: [try up(group(2, [h.cue(id(20), "K1")]), id(1), 0)])
        try assertOutlineMatchesStore(h, "nested group")
        // 5. into a collapsed parent
        h.spy.collapseItem(try XCTUnwrap(h.vc.node(ModelID(id(1)))))
        try h.change(upserts: [try up(h.cue(id(21), "K2"), id(1), 1)])
        try assertOutlineMatchesStore(h, "into collapsed parent")
        // 6. a nested group with its subtree to the top
        try h.change(upserts: [try up(group(2, [h.cue(id(20), "K1")]), nil, 0)], deletes: [ModelID(id(2))])
        try assertOutlineMatchesStore(h, "nested group out")
        // 7. several order-dependent changes in one message
        try h.change(
            upserts: [
                try up(h.cue(id(30), "X"), nil, 0), try up(h.cue(id(31), "Y"), nil, 0),
                try up(h.cue(H.intro.raw, "Intro"), nil, 3), try up(h.cue(id(32), "Z"), nil, 1),
            ], deletes: [H.fade, H.intro])
        try assertOutlineMatchesStore(h, "order dependent")
        // 8. a cue moved from one group to another and back in one message
        try h.change(
            upserts: [
                try up(h.cue(H.radio.raw, "Radio"), id(1), 0), try up(h.cue(H.radio.raw, "Radio"), id(2), 0),
            ])
        try assertOutlineMatchesStore(h, "moved twice")
        // 9. delete a group whose child is selected
        h.spy.expandItem(try XCTUnwrap(h.vc.node(ModelID(id(1)))))
        h.vc.select([ModelID(id(21)), ModelID(id(30))])
        try h.change(deletes: [ModelID(id(1))])
        try assertOutlineMatchesStore(h, "delete group")
        XCTAssertEqual(h.vc.selectedIDs(), [ModelID(id(30))])
        // 10. a group re-sent in place with fewer children
        try h.change(upserts: [try up(group(2, [h.cue(id(20), "K1")]), nil, index(of: id(2)))])
        try assertOutlineMatchesStore(h, "group resent")
        XCTAssertEqual(h.visibleIDs().filter { $0.raw == H.radio.raw }.count, 0)
    }

    func testCuesTargetingAGroupsDescendantRefreshWhenTheGroupIsResent() async throws {
        let h = try await H(collapsed: false)
        let fade = TestSnapshots.cueJSON(
            id: H.fade.raw, number: nil, name: "",
            kind: .object(["type": .string("fade"), "target": .string(H.rain.raw), "duration": .double(5)]))
        try h.change(upserts: [try H.upsertJSON(fade, index: 1)])
        XCTAssertEqual(h.cell("target", H.fade)?.label.stringValue, "2.2")
        let kids = ["Door slam", "Storm", "Radio"].enumerated().map { i, n in
            h.cue([H.door, H.rain, H.radio][i].raw, n)
        }
        let group = TestSnapshots.cueJSON(
            id: H.group.raw, number: "2", name: "Act One", kind: TestSnapshots.groupKind(kids))
        try h.change(upserts: [try H.upsertJSON(group, index: 2)])
        XCTAssertEqual(h.cell("target", H.fade)?.label.stringValue, "Storm")
        try h.change(deletes: [H.group])
        XCTAssertEqual(h.cell("target", H.fade)?.label.stringValue, loc("cue.target.missing"))
    }
}

// MARK: Row context menu, time header toggles, warning marker

extension CueListTests {
    private func menu(_ h: H, _ id: ModelID, pasteboard: NSPasteboard? = nil) throws -> NSMenu {
        if let pasteboard { h.vc.pasteboard = pasteboard }
        let menu = NSMenu()
        h.vc.prepareRowMenu(menu, row: h.spy.row(forItem: try XCTUnwrap(h.vc.node(id))))
        return menu
    }

    private func enabled(_ menu: NSMenu) -> [CueRowMenu.Item: Bool] {
        var out: [CueRowMenu.Item: Bool] = [:]
        menu.update()  // AppKit's own pass must not change what the rules decided
        // The Edit submenu's item is not one of the rule-driven items (its tag is -1).
        for item in menu.items where !item.isSeparatorItem && CueRowMenu.Item.allCases.indices.contains(item.tag) {
            out[CueRowMenu.Item.allCases[item.tag]] = item.isEnabled
        }
        return out
    }

    private func privatePasteboard() -> NSPasteboard {
        let pb = NSPasteboard(name: NSPasteboard.Name("dev.openlab.test.\(UUID().uuidString)"))
        pb.clearContents()
        return pb
    }

    func testRowMenuHasTheSupportedItemsInOrderOnExistingActions() async throws {
        let h = try await H()
        let m = try menu(h, H.intro, pasteboard: privatePasteboard())
        let cue = try XCTUnwrap(h.vc.node(H.intro)).cue
        let title = [cue.number ?? "", cue.shownName(lookup: { h.store.model?.cue($0) })].filter { !$0.isEmpty }.joined(
            separator: " \u{00B7} ")
        XCTAssertFalse(title.isEmpty)
        XCTAssertEqual(
            m.items.map { $0.isSeparatorItem ? "-" : $0.title },
            [
                title, "Edit", "-", "Preview", "Load", "Panic", "-", "Move Playhead to This Cue",
                "Show Cue’s File in Finder", loc("cuelist.menu.openExternal"), loc("cuelist.menu.findFile"), "-",
                "Cut", "Copy", "Paste", "Paste Properties…", "Delete",
            ])
        XCTAssertFalse(try XCTUnwrap(m.items.first).isEnabled, "the title is not a command")
        // Only the rule-driven items carry an item's index as their tag: Edit must not pass for Preview
        // (tag 0), which greyed it with Preview and hid Preview from a lookup by tag.
        let edit = try XCTUnwrap(m.items.first { $0.submenu != nil })
        XCTAssertEqual(edit.tag, -1)
        XCTAssertTrue(edit.isEnabled, "Edit is always open in Edit Mode")
        let previewTag = try XCTUnwrap(CueRowMenu.Item.allCases.firstIndex(of: .preview))
        XCTAssertEqual(m.items.filter { $0.tag == previewTag }.map(\.title), ["Preview"])
        XCTAssertTrue(
            m.items.filter { !$0.isSeparatorItem && $0.submenu == nil && $0.action != nil }.allSatisfy {
                $0.target === h.vc
            },
            "this window's own")
        let transport = m.items.filter { $0.action == #selector(CueListViewController.rowCommand(_:)) }
        XCTAssertEqual(
            transport.compactMap { $0.representedObject as? String },
            ["previewSelected", "loadSelected", "panicSelected"])
    }

    func testRightClickSelectsAnUnselectedRowButKeepsASelectionItIsIn() async throws {
        let h = try await H()
        h.vc.select([H.intro, H.fade])
        _ = try menu(h, H.fade)
        XCTAssertEqual(Set(h.vc.selectedIDs()), [H.intro, H.fade])
        _ = try menu(h, H.group)
        XCTAssertEqual(h.vc.selectedIDs(), [H.group])
        let empty = NSMenu()
        h.vc.prepareRowMenu(empty, row: -1)
        XCTAssertTrue(empty.items.isEmpty)
        XCTAssertEqual(h.vc.selectedIDs(), [H.group])
    }

    func testRowMenuItemsFollowSelectionStateAndClipboard() async throws {
        let h = try await H()
        let pb = privatePasteboard()
        // A group: V previews it; it has no file to reveal and nothing is running to panic.
        for (id, run) in h.store.cueStates where run.state.isActive {
            try h.runtime(#"{"type":"cue_state","cue":"\#(id)","state":"idle"}"#)
        }
        var e = enabled(try menu(h, H.group, pasteboard: pb))
        XCTAssertEqual(e[.preview], true, "a group previews")
        XCTAssertEqual(enabled(try menu(h, H.fade, pasteboard: pb))[.preview], false, "a fade has nothing to preview")
        e = enabled(try menu(h, H.group, pasteboard: pb))
        XCTAssertEqual(e[.panic], false)
        XCTAssertEqual(e[.revealTarget], false)
        XCTAssertEqual(e[.paste], false)
        for item in [CueRowMenu.Item.load, .cut, .copy, .delete] {
            XCTAssertEqual(e[item], true, "\(item)")
        }
        // With the lock on the right-click itself moves the playhead to the row (drawn at once), so
        // there is nowhere to move it; the rule is on the playhead standing elsewhere (below).
        XCTAssertEqual(e[.movePlayhead], false, "the click already put the playhead there")
        // An audio cue with a file on disk: preview and reveal work; a running cue enables Panic.
        let id = "00000000-0000-0000-0000-0000000000c1"
        try h.change(upserts: [
            try H.upsertJSON(h.cue(id, "File", kind: TestSnapshots.audioKind("/tmp/a.wav")), index: 3)
        ])
        try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"running"}"#)
        pb.setString("{}", forType: CueEditor.pasteType)
        e = enabled(try menu(h, ModelID(id), pasteboard: pb))
        XCTAssertEqual(e[.preview], true)
        XCTAssertEqual(e[.revealTarget], true)
        XCTAssertEqual(e[.panic], true)
        XCTAssertEqual(e[.paste], true)
        // A cue already holding the playhead has nowhere to move it.
        try h.runtime(#"{"type":"playhead","list":"\#(H.list)","cue":"\#(id)"}"#)
        XCTAssertEqual(enabled(try menu(h, ModelID(id)))[.movePlayhead], false)
    }

    func testShowModeLocksTheEditingItemsOfTheRowMenuOnly() async throws {
        let h = try await H()
        let pb = privatePasteboard()
        pb.setString("{}", forType: CueEditor.pasteType)
        h.vc.isEditLocked = true  // as the window sets it
        let e = enabled(try menu(h, H.group, pasteboard: pb))
        for item in [CueRowMenu.Item.cut, .copy, .paste, .delete] { XCTAssertEqual(e[item], false, "\(item)") }
        XCTAssertEqual(e[.load], true)
        XCTAssertEqual(e[.movePlayhead], false, "the click already put the playhead there; Show Mode does not lock it")
        for locked in [false, true] {
            let c = CueRowMenu.Context(
                selectedCount: 1, anyPreviewable: false, clickedIsPlayhead: false, clickedHasMedia: false,
                anyActive: false, canPaste: true, canPasteProperties: false, showMode: locked)
            XCTAssertTrue(CueRowMenu.isEnabled(.movePlayhead, c), "a row the playhead is not on, Show Mode \(locked)")
        }
    }

    func testMediaURLIsAbsoluteOrRelativeToTheSavedShow() {
        XCTAssertEqual(CueRowMenu.mediaURL("/a/b.wav", showPath: nil)?.path, "/a/b.wav")
        XCTAssertEqual(CueRowMenu.mediaURL("media/b.wav", showPath: "/shows/x.openlab")?.path, "/shows/media/b.wav")
        XCTAssertNil(CueRowMenu.mediaURL("media/b.wav", showPath: nil))
        XCTAssertNil(CueRowMenu.mediaURL("", showPath: "/shows/x.openlab"))
        XCTAssertNil(CueRowMenu.mediaURL(nil, showPath: "/shows/x.openlab"))
    }

    func testTimeHeaderTogglesBetweenTimeGoneAndTimeLeftPerWindow() async throws {
        let h = try await H()
        let other = try await H()
        let columns = h.spy.tableColumns
        let duration = try XCTUnwrap(columns.first { $0.identifier.rawValue == "duration" })
        XCTAssertTrue(duration.headerCell is TimeHeaderCell)
        XCTAssertFalse(try XCTUnwrap(columns.first { $0.identifier.rawValue == "number" }).headerCell is TimeHeaderCell)
        try h.receive(#"{"type":"progress","items":[{"cue":"\#(H.intro)","elapsed":2.5,"remaining":7.5}]}"#)
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "00:02.50", "counting up")
        // A header click (the delegate hook) switches Duration to the time left, in place.
        h.vc.outlineView(h.spy, didClick: duration)
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "00:07.50")
        XCTAssertEqual((duration.headerCell as? TimeHeaderCell)?.shown, .remaining)
        XCTAssertEqual(duration.headerToolTip, loc("cuelist.time.showFull"))
        // The next tick keeps the choice; with no known end there is no time left, so it counts up.
        try h.receive(#"{"type":"progress","items":[{"cue":"\#(H.intro)","elapsed":3.0,"remaining":null}]}"#)
        XCTAssertEqual(h.cell("duration", H.intro)?.label.stringValue, "00:03.00")
        h.vc.toggleTimeShown("duration")
        XCTAssertEqual(h.vc.timeShown["duration"], .full)
        // Waits count up too; the toggle shows what is left.
        let waits = #"[{"cue":"\#(H.intro)","wait":"pre_wait","elapsed":0.5,"remaining":1.5}]"#
        try h.receive(#"{"type":"progress","items":[],"waits":\#(waits)}"#)
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.stringValue, "00:00.50")
        h.vc.toggleTimeShown("preWait")
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.stringValue, "00:01.50")
        // Another window keeps its own choice; non-time columns ignore the toggle.
        XCTAssertEqual(other.vc.timeShown["preWait"], .full)
        h.vc.toggleTimeShown("name")
        XCTAssertNil(h.vc.timeShown["name"])
    }

    /// One list of locked edits: the row menu and the Edit menu both read it.
    func testShowModeLocksTheSameEditsInBothMenus() {
        let edit = NSMenu()
        for lock in MainMenu.LockedEdit.allCases {
            edit.addItem(NSMenuItem(title: "\(lock)", action: lock.selector, keyEquivalent: ""))
        }
        MainMenu.lockEditItems(in: edit, locked: true)
        XCTAssertTrue(edit.items.allSatisfy { !$0.isEnabled })
        let context = CueRowMenu.Context(
            selectedCount: 1, anyPreviewable: true, clickedIsPlayhead: false, clickedHasMedia: true,
            anyActive: true, canPaste: true, canPasteProperties: true, showMode: true)
        for item in CueRowMenu.Item.allCases {
            // A missing file's search is the Tools menu's Find Missing Files, so Edit Mode's.
            XCTAssertEqual(
                CueRowMenu.isEnabled(item, context), CueRowMenu.lockedEdit(item) == nil && item != .findFile,
                "\(item)")
        }
    }

    func testGroupWithABrokenDescendantShowsBrokenLikeItsChild() async throws {
        let h = try await H()
        try h.runtime(
            #"{"type":"cue_state","cue":"\#(H.group)","state":"broken"},{"type":"group_warning","group":"\#(H.group)","warning":true}"#
        )
        XCTAssertEqual(
            try XCTUnwrap(h.cell("status", H.group)).images[1].accessibilityLabel(), loc("cue.state.broken"))
    }

    /// With two workspaces open, the row menu acts on the window that was right-clicked, never the
    /// key window's selection.
    func testRowMenuActsOnTheClickedWindowNotAnotherOne() async throws {
        let a = try await H()
        let b = try await H()
        let editorA = CueEditor(store: a.store, cueList: a.vc)
        let editorB = CueEditor(store: b.store, cueList: b.vc)
        a.vc.editor = editorA
        b.vc.editor = editorB
        let pbA = privatePasteboard()
        let pbB = privatePasteboard()
        editorA.pasteboard = pbA
        editorB.pasteboard = pbB
        var commandsA: [TransportCommand] = []
        var commandsB: [TransportCommand] = []
        a.vc.onCommand = { command, _ in commandsA.append(command) }
        b.vc.onCommand = { command, _ in commandsB.append(command) }
        a.vc.select([H.intro])  // A holds a selection, as the key window
        let m = try menu(b, H.fade, pasteboard: privatePasteboard())
        func fire(_ item: CueRowMenu.Item) throws {
            let entry = try XCTUnwrap(
                m.items.first {
                    CueRowMenu.Item.allCases.indices.contains($0.tag) && CueRowMenu.Item.allCases[$0.tag] == item
                })
            let target = try XCTUnwrap(entry.target as? CueListViewController)
            XCTAssertTrue(target === b.vc)
            _ = target.perform(try XCTUnwrap(entry.action), with: entry)
        }
        try fire(.load)
        XCTAssertEqual(commandsB, [.loadSelected])
        XCTAssertEqual(commandsA, [])
        try fire(.copy)
        await assertEventually { pbB.string(forType: CueEditor.pasteType) != nil }
        XCTAssertNil(pbA.string(forType: CueEditor.pasteType))
        XCTAssertTrue(try XCTUnwrap(pbB.string(forType: CueEditor.pasteType)).contains(H.fade.raw))
    }

    func testLeftAndRightArrowsCollapseAndExpandTheSelectedGroup() async throws {
        let h = try await H(collapsed: false)
        let group = try XCTUnwrap(h.vc.node(H.group))
        h.vc.select([H.group])
        func press(_ key: Int) {
            let chars = String(UnicodeScalar(key)!)
            let event = NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: 0)
            if let event { h.spy.keyDown(with: event) }
        }
        press(Int(NSLeftArrowFunctionKey))
        XCTAssertFalse(h.spy.isItemExpanded(group))
        press(Int(NSRightArrowFunctionKey))
        XCTAssertTrue(h.spy.isItemExpanded(group))
    }
}

/// The acceptance flows of the playhead and selection (#489) and of GO on a group after a mode
/// change (#496), done as the operator does them, through the app's own window, keys and inspector
/// on an engine of the test's own (stepped virtual device), checked by what the window shows: the
/// highlighted row, the playhead marker and running icons in the status column, and the standby
/// display.
@MainActor
final class PlayheadFlowTests: XCTestCase {
    var app: AppController!
    var engine: TestEngine!
    let wire = WireTap()
    private let sessionScheduler = ManualScheduler()
    var doc: ModelID = "none"
    var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    var store: WorkspaceStore { wc.store }
    var list: ModelID { shownList(of: wc) }

    override func setUp() async throws {
        engine = try await TestEngine.start(osc: name.contains("testX5"))
        NotesKeeper.folder = engine.folder.appendingPathComponent("kept-notes", isDirectory: true)
        let url = engine.infoURL
        let session = EngineSession(
            transport: wire, infoProvider: { EngineConnectionInfo.load(from: url) }, scheduler: sessionScheduler)
        app = AppController(session: session, scheduler: ManualScheduler())
        app.keyWindow = { [unowned self] in app.windows[doc]?.window }
        session.start()
        await assertEventually { session.appClient.state == .connected }
        guard case .success(let new) = await session.newWorkspace() else { return XCTFail("new") }
        doc = new
        await assertEventually {
            self.app.windows[new]?.store.model != nil && self.app.windows[new]?.cueList.listID != nil
        }
        // The operator's own typing is what the key window's first responder says.
        app.isTextEditing = { [unowned self] in
            (app.windows[doc]?.window?.firstResponder as? NSText)?.isEditable == true
        }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1400, height: 900), display: false)
    }

    override func tearDown() async throws {
        NotesNoticePanel.closeAll()
        // A prompt a failed assertion left up must not outlive the test.
        if let prompt = app?.windows[doc]?.cuePrompt?.window {
            prompt.sheetParent?.endSheet(prompt)
            prompt.close()
        }
        app?.closeAllWindows()
        app = nil
        menuBarDelegate = nil
        engine?.stopInBackground()
    }

    // MARK: Doing what the operator does

    func key(
        _ chars: String, code: UInt16, _ flags: NSEvent.ModifierFlags = [], windowNumber: Int = 0
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: windowNumber,
                context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code))
    }

    /// The GOs the window sent.
    func goes() -> Int {
        wire.sent.filter { if case .transport(_, .go) = $0 { return true } else { return false } }.count
    }

    /// The engine has answered a request sent now: replies sent before it are in. A broadcast can be
    /// overtaken by a reply (`hub::distribute`), so what it brings is waited for, not assumed.
    func sync() async { _ = await store.client.send({ .request(id: $0, .listPatchMappings) }) }

    /// `seconds` of device time.
    func play(_ seconds: Double) async throws {
        try await engine.advance(seconds: seconds)
        await sync()
    }

    /// Space, as the key monitor gets it, then a tenth of a second of the show.
    private func space() async throws {
        let before = goes()
        XCTAssertNil(app.handleKeyDown(try key(" ", code: 49)), "Space is GO")
        await assertEventually("GO was sent") { self.goes() == before + 1 }
        await sync()  // answered after the GO: the engine has run it
        try await play(0.1)
    }

    /// What a click on `id`'s row does to the selection, without a press (real presses, with the
    /// table's mouse tracking, are in `PlayheadClickUITests`).
    func click(_ id: ModelID) { wc.cueList.selectAsUser([id]) }

    /// The Mode tab's popup set to `mode`, as the operator picks it.
    private func choose(_ mode: String) async throws {
        let radio = wc.inspector.groupModeRadios[
            try XCTUnwrap(InspectorViewController.groupModes.firstIndex(of: mode))]
        radio.performClick(nil)
        await assertEventually("the engine took the mode") { self.mode(self.group) == mode }
    }

    private func mode(_ id: ModelID) -> String? { store.model?.cue(id)?.raw["kind"]?["mode"]?["type"]?.stringValue }

    // MARK: What the window shows

    /// The label of status image `index` (0: playhead marker, 1: run state) drawn in `id`'s row; nil
    /// when it shows none.
    private func status(_ id: ModelID, _ index: Int) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard row >= 0, col >= 0, let cell = ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell,
            !cell.images[index].isHidden
        else { return nil }
        return cell.images[index].accessibilityLabel()
    }

    private func running(_ id: ModelID) -> Bool { status(id, 1) == loc("cue.state.running") }

    private func standbyText(_ id: ModelID?) throws -> String {
        guard let id else { return loc("masthead.standby.none") }
        let cue = try XCTUnwrap(store.model?.cue(id))
        return [cue.number, store.model?.listName(cue)].compactMap { $0 }.joined(separator: " \u{00B7} ")
    }

    /// The highlighted rows, the playhead marker and the standby display are all on `id` (nil:
    /// nothing highlighted, no marker, nothing standing by).
    func assertAllOn(_ id: ModelID?, file: StaticString = #filePath, line: UInt = #line) async throws {
        await assertEventually("the highlight and the playhead", file: file, line: line) {
            self.wc.cueList.selectedIDs() == (id.map { [$0] } ?? []) && self.store.playheads[self.list] == id
                && self.store.engineHeads[self.list] == id
        }
        let all = wc.cueList.roots.flatMap { [$0] + $0.children }.map(\.id)
        XCTAssertEqual(
            all.filter { status($0, 0) == loc("cue.playhead") }, id.map { [$0] } ?? [], file: file, line: line)
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standbyText(id), file: file, line: line)
        // The sidebar's tree, with this list open in it, draws the same cue as the list and the store: it
        // keeps no selection of its own (with nothing selected it highlights the list's own row).
        if wc.sidebar.openLists.contains(list) {
            XCTAssertEqual(treeHighlight, id, "the sidebar's tree highlights the same cue", file: file, line: line)
            XCTAssertEqual(wc.sidebar.listTable.selectedRowIndexes.count, 1, file: file, line: line)
        }
    }

    /// The cue whose row the sidebar's tree highlights; nil for a list's row or none.
    var treeHighlight: ModelID? {
        let side = wc.sidebar
        let row = side.listTable.selectedRow
        guard side.listRows.indices.contains(row), case .cue(_, let id, _) = side.listRows[row] else { return nil }
        return id
    }

    // MARK: #489: the selection follows the playhead

    var cues: [ModelID] = []
    /// The left mouse button, as the cue list reads it: these tests drive gestures with no real mouse.
    private var mouseIsDown = true

    /// The issue's workspace: Audio cues 1, 2, 3 dropped into a new list, cue 1 clicked.
    private func threeCues() async throws {
        wc.cueList.isLeftButtonDown = { [unowned self] in mouseIsDown }
        let files = try tempFiles(["1.wav", "2.wav", "3.wav"])
        cues = await wc.editor.addFiles(files, parent: nil, index: 0)
        XCTAssertEqual(cues.count, 3)
        try await play(0)
        await playheadSettled(on: cues[2])
        click(cues[0])
        try await assertAllOn(cues[0])
        // The click's own answer is in too (the echo comes before it): a test that opens a move of its own
        // next must not have this one still counted open.
        await sync()
        await sync()
    }

    /// The engine's move of the playhead onto a cue just made has arrived: a click before it would be
    /// followed away from.
    private func playheadSettled(on id: ModelID, line: UInt = #line) async {
        await assertEventually("the playhead arrived", line: line) {
            self.store.playheads[self.list] == id && self.store.engineHeads[self.list] == id
        }
    }

    /// Another client of the workspace (an OSC peer's `/playhead`, another Mac) moves the playhead.
    private func moveElsewhere(to cue: ModelID?) async throws {
        let other = Rig(engine: engine, workspace: doc)
        guard await other.connect(), case .success = await other.store.transport(.setPlayhead(list: list, cue: cue))
        else { return XCTFail("set_playhead elsewhere") }
        other.client.stop()
        await sync()
    }

    func testGoMovesTheHighlight() async throws {
        try await threeCues()
        try await space()
        await assertEventually { running(cues[0]) }
        try await assertAllOn(cues[1])
    }

    func testRepeatedGoWalksTheList() async throws {
        try await threeCues()
        try await space()
        try await space()
        await assertEventually { running(cues[0]) && running(cues[1]) }
        try await assertAllOn(cues[2])
    }

    func testGoPanicSelectTheFirstCueGoFindsEscAHandler() async throws {
        try await threeCues()
        try await space()
        try await assertAllOn(cues[1])
        // Esc as the key path takes it: the key monitor, then the window's dispatch to the focused
        // table. It must find a handler (cancelOperation) rather than fall off the chain and beep.
        let tap = try CancelTap()
        defer { tap.restore() }
        let beeps = Counter()
        app.beep = { beeps.count += 1 }
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        let esc = try key("\u{1B}", code: 53)
        let passed = try XCTUnwrap(app.handleKeyDown(esc), "Esc goes on to the responder too")
        window.sendEvent(passed)
        XCTAssertEqual(tap.taken, 1, "the window found a handler for Esc: no system beep")
        XCTAssertEqual(beeps.count, 0, "the app did not beep")
        try await play(0.05)
        await assertEventually("panic stopped cue 1") {
            try? await self.play(0.5)
            return !self.running(self.cues[0]) && self.store.cueStates[self.cues[0]]?.state.isActive != true
        }
        try await assertAllOn(cues[1])
        click(cues[0])
        try await assertAllOn(cues[0])
        try await space()
        await assertEventually { running(cues[0]) }
        try await assertAllOn(cues[1])
    }

    /// Typing in the inspector holds the highlight while the playhead moves; the click on the
    /// highlighted row (which ends the typing) puts the playhead back on it.
    func testTheTableActionOnTheHighlightedRowResetsThePlayhead() async throws {
        try await threeCues()
        click(cues[1])
        try await assertAllOn(cues[1])
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[1]], "held while the field has focus")
        // The click: the table takes focus, then its selection and action.
        let ov = wc.cueList.outlineView
        XCTAssertTrue(window.makeFirstResponder(ov))
        click(cues[1])
        wc.cueList.rowClicked(ov.row(forItem: wc.cueList.node(cues[1])))
        try await assertAllOn(cues[1])
        await settle()
        try await assertAllOn(cues[1])
    }

    func testAPlayheadMoveFromOutsideFollowsIntoTheTable() async throws {
        try await threeCues()
        try await moveElsewhere(to: cues[2])
        try await assertAllOn(cues[2])
        let ov = wc.cueList.outlineView
        let row = ov.row(forItem: wc.cueList.node(cues[2]))
        XCTAssertTrue(ov.visibleRect.intersects(ov.rect(ofRow: row)), "scrolled into view")
    }

    func testArrowKeysMoveBoth() async throws {
        try await threeCues()
        let ov = wc.cueList.outlineView
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(ov))
        func press(_ chars: String, _ code: UInt16) throws {
            let e = try key(chars, code: code, [.numericPad, .function])
            if let passed = app.handleKeyDown(e) { ov.keyDown(with: passed) }
        }
        try press(String(UnicodeScalar(NSDownArrowFunctionKey)!), 125)
        try await assertAllOn(cues[1])
        try press(String(UnicodeScalar(NSUpArrowFunctionKey)!), 126)
        try await assertAllOn(cues[0])
    }

    func testGoAtTheEndOfTheList() async throws {
        try await threeCues()
        click(cues[2])
        try await assertAllOn(cues[2])
        try await space()
        await assertEventually { running(cues[2]) }
        try await assertAllOn(nil)
    }

    // MARK: What the operator fires leaves the app in the order pressed

    /// `threeCues` with the list focused and cue 2 on the hotkey J.
    private func readyToFire() async throws {
        try await threeCues()
        let j = KeyChord("j").hotkeyJSON
        guard case .success = await store.send(command: .setProperty(cues[1], .triggers(hotkey: j, enabled: true)))
        else { return XCTFail("hotkey") }
        await assertEventually { self.store.model?.cue(self.cues[1])?.raw["triggers"]?["hotkey"] == j }
        try await focusList(on: cues[0])
        await sync()
        wire.forgetSent()
    }

    /// Past the fade of a panic: nothing of the show sounds, and nothing started since `forgetSent`.
    private func assertNothingPlays(_ message: String, line: UInt = #line) async throws {
        await settle()
        try await play(1.5)
        await settle()
        for id in cues {
            XCTAssertFalse(running(id), message, line: line)
            XCTAssertNotEqual(store.cueStates[id]?.state.isActive, true, message, line: line)
            XCTAssertFalse(store.played.contains(id), "never started: \(message)", line: line)
        }
    }

    /// What was fired, as sent: "go", "panic", "hotkey", "up" (a hotkey let go), "head 2" (the playhead moved
    /// to cue 2), "edit".
    private func fired() -> [String] {
        wire.sent.compactMap { message in
            switch message {
            case .panic: return "panic"
            case .hotkey(_, _, _, let up): return up ? "up" : "hotkey"
            case .command: return "edit"
            case .transport(_, .go): return "go"
            case .transport(_, .stopAll): return "stop all"
            case .transport(_, .panic): return "panic behind"
            case .transport(_, .setPlayhead(_, let cue)):
                return "head " + (cue.flatMap { cues.firstIndex(of: $0) }.map { "\($0 + 1)" } ?? "none")
            default: return nil
            }
        }
    }

    /// Space, then Esc before the app has done anything else (its main thread was busy): the show is stopped.
    func testSpaceThenEscAtOncePlaysNothing() async throws {
        try await readyToFire()
        try press(" ", code: 49)
        try press("\u{1B}", code: 53)
        try await assertNothingPlays("a GO pressed before Esc does not play after it")
        XCTAssertEqual(fired(), ["panic"])
    }

    func testAHotkeyThenEscAtOncePlaysNothing() async throws {
        try await readyToFire()
        try press("j", code: 38)
        try press("\u{1B}", code: 53)
        try await assertNothingPlays("a cue hotkey pressed before Esc does not play after it")
        XCTAssertEqual(fired(), ["panic"])
    }

    /// The GO button and Stop All, and the button's GO called off by the workspace's own stop.
    func testTheGoButtonThenStopAllAtOncePlaysNothing() async throws {
        try await readyToFire()
        wc.masthead.goButton.performClick(nil)
        app.perform(.stopAll)
        try await assertNothingPlays("a GO pressed before Stop All does not play after it")
        XCTAssertEqual(fired(), ["stop all"])
    }

    /// Sends `count` edits as a drag does, none waited for. The engine reads no more of a connection with 64
    /// messages unanswered, so what is sent on this one next is read long after.
    @discardableResult
    private func flood(_ count: Int = 400) -> Answers {
        let answers = Answers()
        for n in 0..<count {
            store.client.sendNow(
                { .command(id: $0, .setProperty(self.cues[2], .notes("note \(n)")), coalesce: "flood") },
                completion: { _ in answers.count += 1 })
        }
        return answers
    }
    private final class Answers { var count = 0 }

    /// Esc as a fader is dragged faster than the engine takes the edits: the panic waits for none of them.
    func testAPanicIsHandledBeforeFourHundredEditsSentAheadOfIt() async throws {
        try await readyToFire()
        try await space()
        await assertEventually { self.running(self.cues[0]) }
        wire.forgetSent()
        let edits = flood()
        await app.perform(.panic).value
        XCTAssertLessThan(edits.count, 400, "the panic is answered before the edits are done")
        XCTAssertEqual(wire.sentOn.last?.doc, nil, "on the app's own connection")
        await assertEventually { edits.count == 400 }
        try await play(1.5)
        await assertEventually { !self.running(self.cues[0]) }
        XCTAssertEqual(fired().filter { $0 != "edit" }, ["panic"], "once")
    }

    /// GO, sent and not read by the engine yet, then Esc: the panic is read first and the GO's cue is stopped
    /// by one more, on the GO's connection.
    func testAPanicReadBeforeTheGoAheadOfItStillStopsIt() async throws {
        try await readyToFire()
        let edits = flood()
        try press(" ", code: 49)
        await assertEventually { self.goes() == 1 }
        XCTAssertTrue(store.client.awaitsPress)
        try press("\u{1B}", code: 53)
        await assertEventually { edits.count == 400 }
        await assertEventually("one more panic") { self.fired().contains("panic behind") }
        await sync()  // answered after that panic: the clock, on another connection, does not overtake it
        try await play(1.5)
        await assertEventually { self.store.played.contains(self.cues[0]) }
        await assertEventually("the GO's cue does not play on") {
            self.store.cueStates[self.cues[0]]?.state.isActive != true
        }
        XCTAssertEqual(fired().filter { $0 != "edit" }, ["go", "panic", "panic behind"])
    }

    /// The same for a hotkey, which starts cues in every workspace: so does the panic behind it.
    func testAPanicReadBeforeTheHotkeyAheadOfItStillStopsIt() async throws {
        try await readyToFire()
        let edits = flood()
        try press("j", code: 38)
        await assertEventually { self.fired().contains("hotkey") }
        try press("\u{1B}", code: 53)
        await assertEventually { edits.count == 400 }
        await assertEventually("one more panic") { self.fired().contains("panic behind") }
        await sync()  // answered after that panic: the clock, on another connection, does not overtake it
        try await play(1.5)
        await assertEventually { self.store.played.contains(self.cues[1]) }
        await assertEventually("the hotkey's cue does not play on") {
            self.store.cueStates[self.cues[1]]?.state.isActive != true
        }
        XCTAssertEqual(fired().filter { $0 != "edit" }, ["hotkey", "panic", "panic behind"])
        XCTAssertEqual(wire.sentOn.last?.doc, doc, "the second in the workspace the hotkey started cues in")
    }

    /// GO, or a hotkey, then Esc once or twice before the engine has read any of them. They come on two
    /// connections, so which it carries out first is chance: nothing plays on either way.
    func testEscStopsWhatWasFiredBeforeItWhicheverTheEngineReadsFirst() async throws {
        try await readyToFire()
        for (start, cue) in [(" ", cues[0]), ("j", cues[1])] {
            for escs in [1, 2, 1, 2, 1, 2, 1, 2] {
                guard case .success = await store.transport(.setPlayhead(list: list, cue: cues[0])) else {
                    return XCTFail("playhead")
                }
                await sync()
                wire.forgetSent()
                XCTAssertEqual(kill(engine.pid, SIGSTOP), 0)
                try press(start, code: start == "j" ? 38 : 49)
                await assertEventually { self.goes() == 1 || self.fired().contains("hotkey") }
                for _ in 0..<escs { try press("\u{1B}", code: 53) }
                XCTAssertEqual(kill(engine.pid, SIGCONT), 0)
                await sync()
                await settle()
                await assertEventually("every press is answered, a panic behind one too") {
                    !self.app.session.appClient.awaitsPress && !self.store.client.awaitsPress
                }
                try await play(1.5)
                await assertEventually { self.store.played.contains(cue) }
                await assertEventually("\(start), Esc \(escs) times: nothing plays on") { !self.store.anyActive() }
            }
        }
    }

    /// The engine stands still and a GO gets no answer: the operator is told so after ten seconds. The engine back
    /// at work starts nothing for that press and nobody is told of it twice; GO pressed again plays one cue.
    func testAGoSaidToHaveGotNoAnswerDoesNotPlayOnceTheEngineIsBack() async throws {
        try await readyToFire()
        let waits = ManualScheduler()
        var ahead: UInt64 = 0
        store.client.requestScheduler = waits
        store.client.clock = { SteadyClock.milliseconds() + ahead }
        defer { store.client.requestScheduler = SystemScheduler() }
        let told = { self.store.logEntries.filter { $0.message.contains(loc("error.common.timeout")) }.count }
        let errors = { self.store.logEntries.filter { $0.level == .error }.count }
        let before = errors()
        XCTAssertEqual(kill(engine.pid, SIGSTOP), 0)
        try press(" ", code: 49)
        await assertEventually { self.goes() == 1 }
        await assertEventually { await waits.waitingCount == 1 }
        ahead = 10_000
        try engine.pass(ahead)
        await waits.fire()
        await assertEventually("the operator is told") { told() == 1 }
        XCTAssertEqual(kill(engine.pid, SIGCONT), 0)
        await sync()
        try await assertNothingPlays("it was said not to be done")
        try await assertAllOn(cues[0])
        XCTAssertEqual(errors(), before + 1, "said once")

        try await space()
        await assertEventually { self.running(self.cues[0]) }
        try await assertAllOn(cues[1])
        XCTAssertFalse(running(cues[1]))
        XCTAssertFalse(store.played.contains(cues[1]))
        XCTAssertEqual(errors(), before + 1)
    }

    /// With an alert up no answer is seen until it is closed: the panic behind the GO goes out in the press.
    func testEscWithAnAlertUpSendsThePanicBehindAnUnansweredGoAtOnce() async throws {
        try await readyToFire()
        let edits = flood()
        try press(" ", code: 49)
        await assertEventually { self.goes() == 1 }
        app.isModalUp = { true }
        try press("\u{1B}", code: 53)
        XCTAssertEqual(fired().filter { $0 != "edit" }, ["go", "panic", "panic behind"])
        app.isModalUp = { false }
        await assertEventually { edits.count == 400 }
        await sync()
        XCTAssertEqual(fired().filter { $0 != "edit" }, ["go", "panic", "panic behind"], "once each")
    }

    /// An answered GO, then a playhead move and edits unanswered at the Esc: one panic, and the cue fades. (A
    /// second one during the fade would stop it hard.)
    func testAnOrdinaryPanicIsSentOnceAndFades() async throws {
        try await readyToFire()
        try await space()
        await assertEventually { self.running(self.cues[0]) }
        wire.forgetSent()
        let edits = flood()
        try press(String(UnicodeScalar(NSDownArrowFunctionKey)!), code: 125)
        await assertEventually { self.fired().contains("head 3") }
        XCTAssertTrue(store.client.awaitsPress)
        try press("\u{1B}", code: 53)
        await assertEventually { edits.count == 400 }
        await sync()
        try await play(0.1)
        await assertEventually("fading") { self.store.cueStates[self.cues[0]]?.state == .stopping }
        try await play(1.5)
        await assertEventually { self.store.cueStates[self.cues[0]]?.state.isActive != true }
        XCTAssertEqual(fired().filter { $0 != "edit" }, ["head 3", "panic"])
    }

    /// What is pressed after an Esc is sent once the engine has answered it: read first, it would be stopped.
    func testAGoAfterEscWaitsForThePanicsAnswer() async throws {
        try await readyToFire()
        wire.holdResults = true
        try press("\u{1B}", code: 53)
        try press(" ", code: 49)
        await assertEventually { self.wire.heldCount > 0 }
        await settle()
        XCTAssertEqual(fired(), ["panic"])
        wire.holdResults = false
        wire.releaseResults()
        await assertEventually { self.goes() == 1 }
        await sync()
        try await play(0.1)
        await assertEventually { self.running(self.cues[0]) }
    }

    func testEscThenSpaceAtOncePlaysTheCue() async throws {
        try await readyToFire()
        try press("\u{1B}", code: 53)
        try press(" ", code: 49)
        await assertEventually { self.goes() == 1 }
        await sync()
        try await play(0.1)
        await assertEventually("the GO after the panic plays") { self.running(self.cues[0]) }
        XCTAssertEqual(fired(), ["panic", "go"])
    }

    /// Space, Down, Down, Space in one go: cue 1, then the cue the arrows went to; never cue 2.
    func testSpaceDownSpaceAtOnceKeepsItsOrder() async throws {
        try await readyToFire()
        let down = String(UnicodeScalar(NSDownArrowFunctionKey)!)
        try press(" ", code: 49)
        try press(down, code: 125)
        try press(down, code: 125)
        try press(" ", code: 49)
        await assertEventually { self.goes() == 2 }
        await sync()
        try await play(0.1)
        await assertEventually { self.running(self.cues[0]) && self.running(self.cues[2]) }
        XCTAssertFalse(running(cues[1]))
        XCTAssertEqual(fired(), ["go", "head 2", "head 3", "go"])
    }

    /// A hotkey between two GOs keeps its place, though it is for every workspace and they for one.
    func testAHotkeyBetweenTwoGosKeepsItsPlace() async throws {
        try await readyToFire()
        try press(" ", code: 49)
        try press("j", code: 38)
        try press(" ", code: 49)
        await assertEventually { self.goes() == 2 }
        XCTAssertEqual(fired(), ["go", "hotkey", "go"])
        XCTAssertEqual(
            Set(wire.sentOn.map(\.doc)), [doc], "all on one connection: the engine reads each on its own")
    }

    /// A hotkey let go with an alert up is sent by the release itself, with the press still waiting before it:
    /// an alert opened from a task gives the main queue no turn until it is answered.
    func testAHotkeyLetGoWithAnAlertUpIsSentAtOnceAfterItsPress() async throws {
        try await readyToFire()
        try press("j", code: 38)
        app.isModalUp = { true }
        let up = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyUp, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: "j", charactersIgnoringModifiers: "j", isARepeat: false, keyCode: 38))
        app.handleKeyUp(up)
        XCTAssertEqual(fired(), ["hotkey", "up"])
        await settle()
        XCTAssertEqual(fired(), ["hotkey", "up"], "once each")
    }

    /// Text typed in a cell, Return and Space: the GO goes after the edit. With Esc behind it the edit is
    /// kept and nothing plays.
    func testAGoAfterTypedTextWaitsForItAndEscCallsItOff() async throws {
        try await readyToFire()
        try press("q", code: 12)
        try type("first")
        try pressReturn()
        try press(" ", code: 49)
        try press("\u{1B}", code: 53)
        try await assertNothingPlays("a GO waiting for typed text is called off")
        XCTAssertEqual(store.model?.cue(cues[0])?.name, "first", "the text is kept")
        XCTAssertEqual(goes(), 0)
        wire.forgetSent()
        try press("q", code: 12)
        try type("second")
        try pressReturn()
        try press(" ", code: 49)
        await assertEventually { self.goes() == 1 }
        XCTAssertEqual(fired(), ["edit", "go"])
        await sync()
        try await play(0.1)
        await assertEventually { self.running(self.cues[0]) }
    }

    /// The app's connection ends before the engine answers the panic: it is sent again on the workspace's.
    func testAPanicCutOffWithItsConnectionIsSentAgain() async throws {
        try await readyToFire()
        try await space()
        await assertEventually { self.running(self.cues[0]) }
        wire.forgetSent()
        try press("\u{1B}", code: 53)
        XCTAssertEqual(wire.sentOn.map(\.doc), [nil], "the panic went on the app's connection")
        app.session.appClient.stop()
        XCTAssertEqual(wire.sentOn.map(\.doc), [nil, doc])
        XCTAssertEqual(fired(), ["panic", "panic"])
        try press("\u{1B}", code: 53)
        XCTAssertEqual(wire.sentOn.map(\.doc), [nil, doc, doc], "with the app's down, at once on the workspace's")
    }

    // MARK: #879: the sidebar's cue tree draws the list's selection and chooses as a click in the list does

    /// The sidebar shown on its Cue Lists tab with the workspace's list opened by its triangle.
    private func openTree() throws {
        wc.setVisible(.sidebar, true)
        wc.sidebar.showTab(0)
        wc.window?.layoutIfNeeded()
        let side = wc.sidebar
        let row = try XCTUnwrap(side.listRows.firstIndex(of: .list(0)))
        let cell = try XCTUnwrap(side.listTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? CueListNameCell)
        cell.disclosure.performClick(nil)
        XCTAssertTrue(side.openLists.contains(list), "the list is open in the tree")
    }

    private func treeRow(_ id: ModelID) -> Int? {
        wc.sidebar.listRows.firstIndex { if case .cue(_, let c, _) = $0 { return c == id } else { return false } }
    }

    /// A click on `id`'s row of the tree: the table highlights a row it did not already, then sends its
    /// action for the clicked row (a built press cannot drive the table's own mouse tracking).
    private func treeClick(_ id: ModelID) throws {
        let row = try XCTUnwrap(treeRow(id))
        let table = wc.sidebar.listTable
        if table.selectedRow != row { table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false) }
        XCTAssertTrue(table.target === wc.sidebar)
        XCTAssertEqual(table.action, #selector(SidebarViewController.listClicked))
        wc.sidebar.rowClicked(row)
    }

    /// Esc as the key monitor takes it, then the show runs until the panic has stopped every cue.
    private func escape() async throws {
        _ = app.handleKeyDown(try key("\u{1B}", code: 53))
        await assertEventually("the panic stopped every cue") {
            try? await self.play(0.5)
            return self.store.cueStates.values.allSatisfy { !$0.state.isActive }
        }
    }

    /// Whether the tree draws `id`'s row in its visible part.
    private func treeShows(_ id: ModelID) -> Bool {
        guard let row = treeRow(id) else { return false }
        let table = wc.sidebar.listTable
        return table.rows(in: table.visibleRect).contains(row)
    }

    /// A fault once seen: click cue 1 in the list, then in the tree; GO; Esc; click cue 1 in the tree
    /// again; GO. The tree's row still looked chosen, and choosing a cue there selected it without moving
    /// the playhead, so the second GO started cue 2.
    func testTheStepsAboveTheSecondGoStartsQ1AndTheListAndTreeShowQ1ThenQ2AsStandby() async throws {
        try await threeCues()
        try openTree()
        click(cues[0])
        try await assertAllOn(cues[0])
        try treeClick(cues[0])
        try await assertAllOn(cues[0])
        try await space()
        await assertEventually { running(cues[0]) }
        try await assertAllOn(cues[1])
        try await escape()
        try treeClick(cues[0])
        try await assertAllOn(cues[0])
        try await space()
        await assertEventually("the second GO started cue 1") { running(cues[0]) }
        XCTAssertFalse(running(cues[1]), "cue 2 did not start")
        try await assertAllOn(cues[1])
    }

    /// GO moves the playhead: the tree's highlight moves with the list's on every GO, scrolled into view
    /// when the tree had been scrolled away, and onto a cue inside a group the list had closed.
    func testGoMovesTheTreesHighlightWithTheListsEveryTimeWhileScrolledOrAGroupIsCollapsed()
        async throws
    {
        try await groupWorkspace(["start_first_and_enter"])
        // Enough cues after the group that the tree, in the least window, scrolls.
        var more: [ModelID] = []
        for _ in 0..<30 {
            let added = await wc.editor.add(.memo, at: (parent: nil, index: 2 + more.count))
            more.append(try XCTUnwrap(added))
        }
        await sync()
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 800, height: 500), display: false)
        try openTree()
        click(group)
        try await assertAllOn(group)
        let table = wc.sidebar.listTable
        XCTAssertGreaterThan(table.bounds.height, try XCTUnwrap(table.enclosingScrollView).contentSize.height)
        // The list's group is closed and the tree is scrolled to its end, away from the group.
        wc.cueList.outlineView.collapseItem(wc.cueList.node(group))
        table.scrollRowToVisible(table.numberOfRows - 1)
        XCTAssertFalse(treeShows(group))
        try await space()
        await assertEventually { running(child1) }
        try await assertAllOn(child2)
        XCTAssertTrue(treeShows(child2), "the tree scrolled to the cue standing by")
        try await space()
        try await assertAllOn(cue2)
        XCTAssertTrue(treeShows(cue2))
        for next in more.prefix(3) {
            table.scrollRowToVisible(table.numberOfRows - 1)
            try await space()
            try await assertAllOn(next)
            XCTAssertTrue(treeShows(next))
        }
    }

    /// A click on the tree's row that already looks chosen moves the selection and the playhead to it,
    /// after the playhead moved on by itself (another client) while the tree kept the highlight.
    func testClickingARowInTheTreeThatAlreadyLooksSelectedMovesSelectionAndPlayheadToThatCue() async throws {
        try await threeCues()
        try openTree()
        try treeClick(cues[1])
        try await assertAllOn(cues[1])
        // Typing in the inspector holds the list's (and so the tree's) selection while the playhead moves.
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        XCTAssertEqual(treeHighlight, cues[1], "the tree still highlights cue 2")
        XCTAssertTrue(window.makeFirstResponder(wc.sidebar.listTable))
        try treeClick(cues[1])
        try await assertAllOn(cues[1])
        try await space()
        await assertEventually { running(cues[1]) }
        XCTAssertFalse(running(cues[2]))
        try await assertAllOn(cues[2])
    }

    /// The list, the tree, the inspector, the standby line and the store name one cue after each of the
    /// flows above: a click in the list or the tree, GO, Esc, an arrow key in the tree, a move made by
    /// another client, and choosing the list's own row.
    func testNoOtherViewKeepsItsOwnCopyOfTheSelectedCueOrPlayhead() async throws {
        try await threeCues()
        try openTree()
        func agree(_ id: ModelID, line: UInt = #line) async throws {
            try await assertAllOn(id, line: line)
            XCTAssertEqual(wc.inspector.selection, [id], "the inspector shows it", line: line)
        }
        try treeClick(cues[2])
        try await agree(cues[2])
        click(cues[0])
        try await agree(cues[0])
        try await space()
        try await agree(cues[1])
        try await escape()
        try await agree(cues[1])
        try treeClick(cues[0])
        try await agree(cues[0])
        let table = wc.sidebar.listTable
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(table))
        let down = try key(String(UnicodeScalar(NSDownArrowFunctionKey)!), code: 125, [.numericPad, .function])
        if let passed = app.handleKeyDown(down) { table.keyDown(with: passed) }
        try await agree(cues[1])
        try await moveElsewhere(to: cues[2])
        try await agree(cues[2])
        // The list's own row shows the list in the inspector; the cue rows still choose cues after it.
        wc.sidebar.rowClicked(try XCTUnwrap(wc.sidebar.listRows.firstIndex(of: .list(0))))
        XCTAssertFalse(wc.inspector.cueListView.isHidden, "the list's row shows the list")
        try treeClick(cues[0])
        XCTAssertTrue(wc.inspector.cueListView.isHidden, "a cue row shows the cue")
        try await agree(cues[0])
    }

    /// Up and Down with the keys in the tree: the list's highlight, the standby line and the inspector
    /// follow, and GO starts the cue they reached.
    func testArrowKeysInTheTreeTheMainListStandbyLineAndInspectorFollow() async throws {
        try await threeCues()
        try openTree()
        let table = wc.sidebar.listTable
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(table))
        try treeClick(cues[0])
        try await assertAllOn(cues[0])
        func press(_ chars: String, _ code: UInt16) throws {
            let e = try key(chars, code: code, [.numericPad, .function])
            if let passed = app.handleKeyDown(e) { table.keyDown(with: passed) }
        }
        try press(String(UnicodeScalar(NSDownArrowFunctionKey)!), 125)
        try await assertAllOn(cues[1])
        XCTAssertEqual(wc.inspector.selection, [cues[1]], "the inspector shows cue 2")
        try press(String(UnicodeScalar(NSDownArrowFunctionKey)!), 125)
        try await assertAllOn(cues[2])
        XCTAssertEqual(wc.inspector.selection, [cues[2]])
        try press(String(UnicodeScalar(NSUpArrowFunctionKey)!), 126)
        try await assertAllOn(cues[1])
        XCTAssertEqual(wc.inspector.selection, [cues[1]])
        XCTAssertTrue(window.firstResponder === table, "the keys stay in the tree")
        try await space()
        await assertEventually { running(cues[1]) }
        try await assertAllOn(cues[2])
    }

    /// A digit typed while the tree has focus is no transport key; it must not pick the row whose cue
    /// number starts with it, which would move the playhead there.
    func testATypedDigitInTheTreeLeavesTheSelectionAndPlayhead() async throws {
        try await threeCues()
        try openTree()
        let table = wc.sidebar.listTable
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(table))
        try treeClick(cues[0])
        try await assertAllOn(cues[0])
        let e = try key("3", code: 20)
        if let passed = app.handleKeyDown(e) { table.keyDown(with: passed) }
        await sync()
        await settle()
        try await assertAllOn(cues[0])
    }

    // MARK: Selected-cue keys come from the model

    private func hk(_ key: String) -> String { AppControllerTests.hotkey(key) }

    private func isLoaded(_ id: ModelID) -> Bool { status(id, 1) == loc("cue.state.loaded") }

    /// A workspace with Load Selected moved from L to K: K loads the selected cue, L does nothing as
    /// Load Selected, and a cue with its hotkey on L starts in the app and the engine alike.
    func testRemappedLoadSelectedKeyLoadsAndTheOldKeyIsFreeForACueHotkey() async throws {
        try await threeCues()
        try await store.setHotkeys(#"{"load_selected":\#(hk("k"))}"#)
        await assertEventually { self.app.frontKeys.chord(for: .loadSelected) == KeyChord("k") }
        let l = try key("l", code: 37)
        XCTAssertTrue(app.handleKeyDown(l) === l, "L is no longer a transport key")
        await sync()
        await settle()
        XCTAssertFalse(isLoaded(cues[0]), "L did not load the selected cue")
        XCTAssertNil(app.handleKeyDown(try key("k", code: 40)), "K is Load Selected")
        await assertEventually("K loaded the selected cue") { self.isLoaded(self.cues[0]) }

        _ = await store.send(command: .setProperty(cues[1], .triggers(hotkey: KeyChord("l").hotkeyJSON, enabled: true)))
        await assertEventually { self.store.model?.cueHotkeys.contains { $0.chord == KeyChord("l") } == true }
        XCTAssertNil(app.handleKeyDown(try key("l", code: 37)), "the cue's hotkey takes L")
        await sync()
        try await play(0.1)
        await assertEventually("the engine started the cue on L") { self.running(self.cues[1]) }
        XCTAssertFalse(running(cues[0]))
    }

    /// Cues with their hotkeys on L and P, which the workspace still maps to Load and Pause/Resume
    /// Selected: the keys do the workspace's job, neither cue runs, and the log says so for both.
    func testACueHotkeyOnAStillMappedSelectedCueKeyNeverStartsTheCue() async throws {
        try await threeCues()
        for (cue, chord) in [(cues[1], "l"), (cues[2], "p")] {
            _ = await store.send(
                command: .setProperty(cue, .triggers(hotkey: KeyChord(chord).hotkeyJSON, enabled: true)))
        }
        await assertEventually { self.store.model?.cueHotkeys.count == 2 }
        XCTAssertNil(app.handleKeyDown(try key("l", code: 37)), "L is Load Selected")
        await assertEventually("L loaded the selected cue") { self.isLoaded(self.cues[0]) }
        XCTAssertFalse(running(cues[1]))
        try await space()
        await assertEventually { running(cues[0]) }
        click(cues[0])
        XCTAssertNil(app.handleKeyDown(try key("p", code: 35)), "P is Pause/Resume Selected")
        await assertEventually("P paused the selected cue") { self.status(self.cues[0], 1) == loc("cue.state.paused") }
        try await play(0.1)
        XCTAssertFalse(running(cues[1]))
        XCTAssertFalse(running(cues[2]))
        XCTAssertNil(status(cues[2], 1))
        for chord in ["L", "P"] {
            let warning = String(format: loc("hotkeys.warn.shadowed"), chord)
            XCTAssertTrue(
                store.logEntries.contains { $0.level == .warn && $0.message == warning }, "\(chord): \(warning)")
        }
    }

    /// Another client changes the mapping while this workspace is open: the next key press follows
    /// it; no reopen.
    func testAMappingChangedByAnotherClientIsFollowedByTheNextKeyPress() async throws {
        try await threeCues()
        let other = Rig(engine: engine, workspace: doc)
        let connected = await other.connect()
        XCTAssertTrue(connected)
        addTeardownBlock { @MainActor in other.client.stop() }
        try await other.store.setHotkeys(#"{"load_selected":\#(hk("k"))}"#)
        await assertEventually { self.app.frontKeys.chord(for: .loadSelected) == KeyChord("k") }
        XCTAssertEqual(app.frontKeys.chord(for: .loadSelected), KeyChord("k"))
        XCTAssertNil(app.handleKeyDown(try key("k", code: 40)))
        await assertEventually { self.isLoaded(self.cues[0]) }

        click(cues[1])
        try await other.store.setHotkeys(#"{"load_selected":\#(hk("j"))}"#)
        await assertEventually { self.app.frontKeys.chord(for: .loadSelected) == KeyChord("j") }
        XCTAssertEqual(app.frontKeys.chord(for: .loadSelected), KeyChord("j"))
        let k = try key("k", code: 40)
        XCTAssertTrue(app.handleKeyDown(k) === k, "K is free again")
        XCTAssertNil(app.handleKeyDown(try key("j", code: 38)))
        await assertEventually("J loaded cue 2") { self.isLoaded(self.cues[1]) }
        XCTAssertFalse(isLoaded(cues[2]))
    }

    // MARK: In-place cue number and name (#493)

    var fade: ModelID = "none"

    /// The issue's workspace: Audio cue 1 named "intro", Audio cue 2, a Fade cue 3 fading cue 1 with its
    /// default name. Cue 2 is highlighted and the cue list has the focus, as after a click.
    func editWorkspace() async throws {
        wc.cueList.isLeftButtonDown = { false }
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        cues = await wc.editor.addFiles(try tempFiles(["a.wav", "b.wav"]), parent: nil, index: 0)
        XCTAssertEqual(cues.count, 2)
        let added = await wc.editor.add(.fade, after: [cues[1]])
        fade = try XCTUnwrap(added)
        for (id, number) in zip(cues + [fade], ["1", "2", "3"]) {
            guard case .success = await store.send(command: .setNumber(id, number)) else { return XCTFail("number") }
        }
        guard case .success = await store.send(command: .setProperty(cues[0], .name("intro"))),
            case .success = await store.send(command: .setProperty(fade, .target(cues[0])))
        else { return XCTFail("setup") }
        await sync()
        await assertEventually("the workspace is shown") {
            self.cell(self.fade, "name") == "fade intro" && self.cell(self.cues[0], "name") == "intro"
        }
        try await focusList(on: cues[1])
    }

    func focusList(on id: ModelID) async throws {
        click(id)
        try await assertAllOn(id)
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
    }

    /// The text the cue list draws in `column` of `id`'s row.
    func cell(_ id: ModelID, _ column: String) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        guard row >= 0, col >= 0, let cell = ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell
        else { return nil }
        return cell.label.stringValue
    }

    /// A key as the app takes it: the key monitor, then the window's dispatch to the first responder.
    func press(_ chars: String, code: UInt16 = 0) throws {
        let window = try XCTUnwrap(wc.window)
        let event = try key(chars, code: code, windowNumber: window.windowNumber)
        if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
    }

    func type(_ text: String) throws {
        for c in text { try press(String(c), code: c == "." ? 47 : 0) }
    }

    func pressReturn() throws { try press("\r", code: 36) }

    /// The words of the sheet the window shows (a refusal or a notice).
    private func sheetTexts(_ window: NSWindow) -> [String] {
        func texts(_ view: NSView) -> [String] {
            ((view as? NSTextField).map { [$0.stringValue] } ?? []) + view.subviews.flatMap(texts)
        }
        return window.attachedSheet?.contentView.map(texts) ?? []
    }

    /// The cell being edited, with its text selected, is what the window is typing into.
    private func assertEditing(_ id: ModelID, _ column: String, text: String, line: UInt = #line) throws {
        XCTAssertEqual(wc.cueList.editingCell?.id, id, line: line)
        XCTAssertEqual(wc.cueList.editingCell?.column, column, line: line)
        let editor = try XCTUnwrap(wc.window?.firstResponder as? NSTextView, "typing in the cell", line: line)
        XCTAssertTrue(editor.delegate === wc.cueList.cellEditor, line: line)
        XCTAssertEqual(editor.string, text, line: line)
        XCTAssertEqual(
            editor.selectedRange(), NSRange(location: 0, length: (text as NSString).length), "selected", line: line)
    }

    /// `committed`: the field stays over its cell, not typed in, until the engine has answered.
    private func assertNotEditing(committed: Bool = false, line: UInt = #line) {
        XCTAssertNil(wc.cueList.editingCell, line: line)
        XCTAssertTrue(wc.window?.firstResponder === wc.cueList.outlineView, "the keys are the list's again", line: line)
        if !committed { XCTAssertNil(wc.cueList.cellEditor.superview, line: line) }
    }

    private func assertTheFieldLeaves() async {
        await assertEventually("the field has left its cell") { self.wc.cueList.cellEditor.superview == nil }
    }

    func testNKeyEditsTheNumberWithItsTextSelected() async throws {
        try await editWorkspace()
        try press("n", code: 45)
        try assertEditing(cues[1], "number", text: "2")
        XCTAssertEqual(goes(), 0)
        try await assertAllOn(cues[1])
    }

    func testQKeyEditsTheName() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        try press("q", code: 12)
        try assertEditing(cues[0], "name", text: "intro")
        XCTAssertEqual(goes(), 0)
    }

    /// QLab 5's pre-wait, duration and post-wait keys (E, D, W) open that cell of the selected cue.
    /// D on a cue whose duration is its file's opens nothing, and the key is still taken (no beep).
    func testEDAndWKeysOpenTheWaitAndDurationCells() async throws {
        try await editWorkspace()
        try await focusList(on: fade)
        for (chars, code, column) in [("e", UInt16(14), "preWait"), ("d", 2, "duration"), ("w", 13, "postWait")] {
            try press(chars, code: code)
            XCTAssertEqual(wc.cueList.editingCell?.id, fade, column)
            XCTAssertEqual(wc.cueList.editingCell?.column, column)
            XCTAssertTrue((wc.window?.firstResponder as? NSTextView)?.delegate === wc.cueList.cellEditor, column)
            wc.cueList.cancelCellEdit()
        }
        try await focusList(on: cues[0])
        let window = try XCTUnwrap(wc.window)
        XCTAssertNil(app.handleKeyDown(try key("d", code: 2, windowNumber: window.windowNumber)), "taken")
        XCTAssertNil(wc.cueList.editingCell, "an Audio cue's duration is not typed")
        XCTAssertEqual(goes(), 0)
    }

    /// U1: Q1 selected, a cue added from the strip, then Undo: the cue is gone and no cue is selected (the
    /// selection does not move to the next cue, though the playhead does); the strip's button again adds at
    /// the end of the list.
    func testUndoingAnAddLeavesNoCueSelectedAndTheNextAddGoesToTheEnd() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        let addedID = await wc.editor.add(.audio)
        let added = try XCTUnwrap(addedID, "a cue added after the first")
        XCTAssertEqual(wc.cueList.roots.firstIndex { $0.id == added }, 1, "added right after the selected cue")
        await assertEventually("the new cue is selected and holds the playhead") {
            self.wc.cueList.selectedIDs() == [added] && self.store.engineHeads[self.list] == added
        }
        await wc.editor.undo()
        await assertEventually("the cue is gone and the playhead moved on") {
            self.wc.cueList.node(added) == nil && self.store.playheads[self.list] != added
        }
        XCTAssertEqual(wc.cueList.selectedIDs(), [], "no cue is selected after the undo")
        let againID = await wc.editor.add(.audio)
        let again = try XCTUnwrap(againID, "a second add")
        XCTAssertEqual(wc.cueList.roots.last?.id, again, "with nothing selected the cue goes at the end")
    }

    /// D2: redoing an add brings the cue back selected, so the list's highlight and the inspector agree.
    func testRedoingAnAddSelectsTheCueItBringsBack() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        let addedID = await wc.editor.add(.audio)
        let added = try XCTUnwrap(addedID)
        await wc.editor.undo()
        await assertEventually("the add is undone") { self.wc.cueList.node(added) == nil }
        XCTAssertEqual(wc.cueList.selectedIDs(), [])
        await wc.editor.redo()
        await assertEventually("the cue is back") { self.wc.cueList.node(added) != nil }
        XCTAssertEqual(wc.cueList.selectedIDs(), [added], "the redone cue is the highlighted row")
        XCTAssertEqual(wc.inspector.selection, [added], "and the inspector shows it")
    }

    /// U5: three empty rows stand below the last cue, and a press on one (or on the filler under a short
    /// list) deselects everything; the inspector then shows no cue.
    func testEmptyRowsBelowTheLastCueDeselectOnAPress() async throws {
        try await editWorkspace()
        let outline = wc.cueList.outlineView
        let rows = outline.numberOfRows
        let last = outline.rect(ofRow: rows - 1)
        let spare = CGFloat(CueOutlineView.spareRows) * (outline.rowHeight + outline.intercellSpacing.height)
        XCTAssertGreaterThanOrEqual(outline.frame.height, last.maxY + spare - 1, "three empty rows below the last cue")
        // A list that fills its view still ends on them: the view is made shorter than the cues.
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        scroll.setFrameSize(NSSize(width: scroll.frame.width, height: last.maxY - 20))
        scroll.layoutSubtreeIfNeeded()
        outline.tile()
        XCTAssertGreaterThanOrEqual(
            outline.frame.height, last.maxY + spare - 1, "a full list gets the three rows added")
        try await focusList(on: cues[0])
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]])
        let window = try XCTUnwrap(wc.window)
        func press(_ view: NSView, at point: NSPoint) throws {
            let e = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: .leftMouseDown, location: view.convert(point, to: nil), modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
            view.mouseDown(with: e)
        }
        try press(outline, at: NSPoint(x: 200, y: last.maxY + 30))
        XCTAssertEqual(wc.cueList.selectedIDs(), [], "a press on an empty row deselects")
        await assertEventually("the inspector shows no cue") { self.wc.inspector.cueForEdit == nil }
        // The filler under a short list is the clip view's.
        wc.cueList.selectAsUser([cues[0]])
        let clip = try XCTUnwrap(outline.enclosingScrollView?.contentView as? BlankDeselectingClipView)
        try press(clip, at: NSPoint(x: 20, y: 5))
        XCTAssertEqual(wc.cueList.selectedIDs(), [], "a press on the filler deselects")
    }

    /// C steps the selected cues' continue mode and F flags them: every selected cue takes the first
    /// one's next value, the list draws it, and one undo takes it back. Nothing in Show Mode.
    func testCAndFKeysStepTheContinueModeAndFlagTheSelection() async throws {
        try await editWorkspace()
        func mode(_ id: ModelID) -> String? { store.model?.cue(id)?.raw["continue_mode"]?.stringValue }
        func flagged(_ id: ModelID) -> Bool { store.model?.cue(id)?.raw["flagged"] == .bool(true) }
        try await focusList(on: cues[0])
        try press("c", code: 8)
        await assertEventually("auto-continue") { mode(self.cues[0]) == "auto_continue" }
        try press("c", code: 8)
        await assertEventually("auto-follow") { mode(self.cues[0]) == "auto_follow" }
        XCTAssertEqual(wc.cueList.flagMarker(try XCTUnwrap(wc.cueList.node(cues[0])), expanded: true), nil)
        wc.cueList.selectAsUser([cues[0], cues[1]])
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        try press("c", code: 8)
        await assertEventually("both go to the first cue's next mode") {
            mode(self.cues[0]) == "do_not_continue" && mode(self.cues[1]) == "do_not_continue"
        }
        try press("f", code: 3)
        await assertEventually("both are flagged") { flagged(self.cues[0]) && flagged(self.cues[1]) }
        XCTAssertEqual(wc.cueList.flagMarker(try XCTUnwrap(wc.cueList.node(cues[1])), expanded: true), .solid)
        await wc.editor.undo()
        await assertEventually("one undo unflags both") { !flagged(self.cues[0]) && !flagged(self.cues[1]) }
        wc.setShowMode(true)
        try press("f", code: 3)
        try press("c", code: 8)
        await sync()
        XCTAssertFalse(flagged(cues[0]), "Show Mode locks the keys")
        XCTAssertEqual(mode(cues[0]), "do_not_continue")
        wc.setShowMode(false)
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.inspector.nameField))
        try press("f", code: 3)
        await sync()
        XCTAssertFalse(flagged(cues[0]), "F typed in a field is a letter")
        XCTAssertEqual(goes(), 0)
    }

    // MARK: The cue-editing keys as a key map (TRG-07)

    private func notes(_ id: ModelID) -> String? { store.model?.cue(id)?.raw["notes"]?.stringValue }

    /// With a cue list chosen in the sidebar the inspector shows the list, so the notes key (O) opens
    /// nothing: what is typed must not land in a cue's notes that nothing on screen shows.
    func testOKeyWithACueListShownEditsNoHiddenCuesNotes() async throws {
        try await editWorkspace()
        // The one list is already the highlighted row: the click chooses it without a selection change.
        wc.sidebar.chooseList(atRow: 0)
        XCTAssertFalse(wc.inspector.cueListView.isHidden, "the list is shown")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        try press("o", code: 31)
        XCTAssertFalse(wc.window?.firstResponder === wc.inspector.notesView, "no caret in hidden notes")
        try type("hi")
        await sync()
        for id in cues { XCTAssertNotEqual(notes(id), "hi") }
        XCTAssertFalse(wc.inspector.cueListView.isHidden)
    }

    /// The notes key (O): the inspector comes up on its Basics tab with the caret in the selected cue's
    /// notes, whatever tab it showed and whether it was shown at all; what is typed is the cue's notes.
    func testOKeyOpensTheSelectedCuesNotesForTyping() async throws {
        try await editWorkspace()
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        try press("o", code: 31)
        XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, "basics")
        XCTAssertTrue(wc.window?.firstResponder === wc.inspector.notesView, "the notes take the caret")
        try type("hi")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        await assertEventually("the notes were saved to cue 2") { self.notes(self.cues[1]) == "hi" }
        XCTAssertEqual(goes(), 0)

        wc.setVisible(.inspector, false)
        try await focusList(on: cues[0])
        try press("o", code: 31)
        XCTAssertTrue(wc.isVisible(.inspector), "a hidden inspector is shown")
        XCTAssertTrue(wc.window?.firstResponder === wc.inspector.notesView)
        XCTAssertEqual(wc.inspector.notesView.string, "", "cue 1's notes, not cue 2's")
    }

    /// Double-clicking a Number, Name or Target cell opens it in place; Return keeps what was typed,
    /// Esc leaves the cue as it was. The double-click is the table's double action for that cell
    /// (`doubleClick(row:column:)`), not mouse presses; the keys go through the app's key handling.
    func testDoubleClickOnNumberNameOrTargetEditsInPlaceEnterCommitsEscLeavesItUnchanged() async throws {
        try await editWorkspace()
        for (id, column, typed, shown) in [
            (cues[1], "number", "2.5", "2.5"), (cues[0], "name", "entrance", "entrance"),
            (fade, "target", "2.5", "2.5"),
        ] {
            let before = cell(id, column)
            try doubleClick(id, column)
            await assertEventually("\(column) opens") { self.wc.cueList.editingCell?.column == column }
            XCTAssertEqual(wc.cueList.editingCell?.id, id)
            try type("99")
            try press("\u{1B}", code: 53)
            assertNotEditing()
            XCTAssertEqual(cell(id, column), before, "Esc leaves \(column) unchanged")

            try doubleClick(id, column)
            await assertEventually("\(column) opens again") { self.wc.cueList.editingCell?.column == column }
            try type(typed)
            try pressReturn()
            await assertEventually("Return keeps \(column)") { self.cell(id, column) == shown }
        }
        XCTAssertEqual(store.model?.cue(cues[1])?.number, "2.5")
        XCTAssertEqual(store.model?.cue(fade)?.raw["kind"]?["target"]?.stringValue, cues[1].raw)
        XCTAssertEqual(goes(), 0, "Return fired no GO")
    }

    /// What the table's double action does for a double-click on `id`'s `column` cell. The table's own
    /// mouse tracking needs the window to be key, which a test run cannot count on; the real presses
    /// are in `CueListUITests` (double-click Number, Name and Target, then Return).
    func doubleClick(_ id: ModelID, _ column: String) throws {
        let ov = wc.cueList.outlineView
        let row = ov.row(forItem: try XCTUnwrap(wc.cueList.node(id)))
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        XCTAssertTrue(row >= 0 && col >= 0, "\(column) of the row is shown")
        wc.cueList.doubleClick(row: row, column: col)
    }

    /// D on an Audio cue, whose duration is its file's: no field opens, nothing is sent, and the key is
    /// taken (it never reaches the window, which would beep).
    func testDOnACueWhoseDurationCannotBeEditedDoesNothingAndDoesNotBeep() async throws {
        try await editWorkspace()
        let beeps = Counter()
        app.beep = { beeps.count += 1 }
        let sent = wire.commands.count
        let window = try XCTUnwrap(wc.window)
        XCTAssertNil(app.handleKeyDown(try key("d", code: 2, windowNumber: window.windowNumber)), "taken")
        await sync()
        XCTAssertNil(wc.cueList.editingCell)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "the keys stay with the list")
        XCTAssertEqual(wire.commands.count, sent, "nothing was sent")
        XCTAssertEqual(beeps.count, 0)
        try await assertAllOn(cues[1])
    }

    /// Several cues selected: C and F give every one of them the value the first one moves to, in one
    /// undo step. N, Q and T open no field: a number, a name and a target belong to one cue (assumed,
    /// recorded in the QLab behaviour notes). E, D, W and O are in the tests below.
    func testSeveralCuesSelectedAnEditingKeyEditsTheValueOnAllOfThem() async throws {
        try await editWorkspace()
        func mode(_ id: ModelID) -> String? { store.model?.cue(id)?.raw["continue_mode"]?.stringValue }
        func flagged(_ id: ModelID) -> Bool { store.model?.cue(id)?.raw["flagged"] == .bool(true) }
        let all = cues + [fade]
        wc.cueList.selectAsUser(all)
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        try press("c", code: 8)
        await assertEventually("every cue auto-continues") { all.allSatisfy { mode($0) == "auto_continue" } }
        try press("f", code: 3)
        await assertEventually("every cue is flagged") { all.allSatisfy(flagged) }
        for id in all {
            XCTAssertEqual(wc.cueList.flagMarker(try XCTUnwrap(wc.cueList.node(id)), expanded: true), .solid)
        }
        await wc.editor.undo()
        await assertEventually("one undo unflags them all") { all.allSatisfy { !flagged($0) } }
        XCTAssertTrue(all.allSatisfy { mode($0) == "auto_continue" }, "and leaves the continue step")
        let beeps = Counter()
        app.beep = { beeps.count += 1 }
        let window = try XCTUnwrap(wc.window)
        for (chars, code) in [("n", UInt16(45)), ("q", 12), ("t", 17)] {
            XCTAssertNil(app.handleKeyDown(try key(chars, code: code, windowNumber: window.windowNumber)), chars)
            XCTAssertNil(wc.cueList.editingCell, chars)
            XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, chars)
        }
        XCTAssertEqual(beeps.count, 0)
        XCTAssertEqual(wc.cueList.selectedIDs().count, 3, "the selection stays")
    }

    // MARK: Editing keys with several cues selected (QLab 5.6.5 as measured)

    /// Three Audio cues, each given its own starting values, all selected with the list focused.
    private func threeAudioCuesSelected(
        modes: [String] = ["do_not_continue", "do_not_continue", "do_not_continue"],
        flags: [Bool] = [false, false, false], preWaits: [Double] = [0, 0, 0], postWaits: [Double] = [0, 0, 0],
        notes: [String] = ["", "", ""]
    ) async throws -> [ModelID] {
        try await editWorkspace()
        let three = await wc.editor.addFiles(try tempFiles(["x.wav", "y.wav", "z.wav"]), parent: nil, index: 0)
        XCTAssertEqual(three.count, 3)
        for (i, id) in three.enumerated() {
            for property: CueProperty in [
                .continueMode(modes[i]), .flagged(flags[i]), .preWait(preWaits[i]), .postWait(postWaits[i]),
                .notes(notes[i]),
            ] {
                guard case .success = await store.send(command: .setProperty(id, property)) else {
                    XCTFail("setup \(property)")
                    return three
                }
            }
        }
        await sync()
        wc.cueList.selectAsUser(three)
        await assertEventually("the inspector shows all three") { Set(self.wc.inspector.selection) == Set(three) }
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        return three
    }

    /// The continue mark the list draws for `id` (nil: none).
    private func continueMark(_ id: ModelID) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("continue"))
        guard let cell = ov.view(atColumn: col, row: ov.row(forItem: node), makeIfNecessary: true) as? CueCell,
            let mark = cell.images.first, !mark.isHidden
        else { return nil }
        return mark.accessibilityLabel()
    }

    /// The inspector field the window is typing into.
    private func typingIn(_ field: NSTextField) -> Bool {
        (wc.window?.firstResponder as? NSTextView)?.delegate === field
    }

    /// C with three cues at do-not-continue, auto-continue and auto-follow: all three take the first
    /// one's next mode (auto-continue), the next press all auto-follow; one undo puts each back.
    func testSeveralCuesSelectedCGivesThemAllTheFirstCuesNextContinueMode() async throws {
        let three = try await threeAudioCuesSelected(modes: ["do_not_continue", "auto_continue", "auto_follow"])
        let cont = loc("cue.continue.autoContinue")
        let follow = loc("cue.continue.autoFollow")
        try press("c", code: 8)
        await assertEventually("all auto-continue") { three.allSatisfy { self.continueMark($0) == cont } }
        try press("c", code: 8)
        await assertEventually("all auto-follow") { three.allSatisfy { self.continueMark($0) == follow } }
        await wc.editor.undo()
        await assertEventually("one undo: all auto-continue again") {
            three.allSatisfy { self.continueMark($0) == cont }
        }
        await wc.editor.undo()
        await assertEventually("the next undo: each its own mode") {
            self.continueMark(three[0]) == nil && self.continueMark(three[1]) == cont
                && self.continueMark(three[2]) == follow
        }
        XCTAssertTrue(wc.window?.firstResponder === wc.cueList.outlineView, "the keys stay with the list")
        XCTAssertEqual(goes(), 0)
    }

    /// F with three cues unflagged, flagged, unflagged: all three flagged (the first one's toggle),
    /// the next press all unflagged; one undo puts the flags back as they were.
    func testSeveralCuesSelectedFGivesThemAllTheFirstCuesToggledFlag() async throws {
        let three = try await threeAudioCuesSelected(flags: [false, true, false])
        /// The flag the row draws; "none" when it draws none.
        func marker(_ id: ModelID) -> String {
            guard let node = wc.cueList.node(id) else { return "gone" }
            return wc.cueList.flagMarker(node, expanded: true).map { "\($0)" } ?? "none"
        }
        try press("f", code: 3)
        await assertEventually("all flagged") { three.map(marker) == ["solid", "solid", "solid"] }
        try press("f", code: 3)
        await assertEventually("all unflagged") { three.map(marker) == ["none", "none", "none"] }
        await wc.editor.undo()
        await assertEventually("one undo: all flagged") { three.map(marker) == ["solid", "solid", "solid"] }
        await wc.editor.undo()
        await assertEventually("the next undo: only the middle one") {
            three.map(marker) == ["none", "solid", "none"]
        }
        XCTAssertTrue(wc.window?.firstResponder === wc.cueList.outlineView)
    }

    /// E (and W) with three cues of different waits: the inspector's one wait field takes the caret,
    /// showing Mixed; 7 typed and Return gives all three rows 7 s, the keys go back to the list, and
    /// one undo puts each cue's own wait back.
    func testSeveralCuesSelectedEAndWTypeOneWaitIntoTheInspectorForAllOfThem() async throws {
        let three = try await threeAudioCuesSelected(preWaits: [0, 1, 2], postWaits: [3, 4, 5])
        wc.setVisible(.inspector, false)
        let beeps = Counter()
        app.beep = { beeps.count += 1 }
        for (chars, code, column, field, before) in [
            ("e", UInt16(14), "preWait", wc.inspector.preWaitField, ["00:00.00", "00:01.00", "00:02.00"]),
            ("w", 13, "postWait", wc.inspector.postWaitField, ["00:03.00", "00:04.00", "00:05.00"]),
        ] {
            wc.inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
            try press(chars, code: code)
            XCTAssertTrue(wc.isVisible(.inspector), "\(chars): the inspector is shown")
            XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, "basics", chars)
            XCTAssertTrue(typingIn(field), "\(chars): the inspector's one field takes the caret")
            XCTAssertNil(wc.cueList.editingCell, "\(chars): no cell of the list opens")
            XCTAssertEqual(field.stringValue, "", "\(chars): the values differ")
            XCTAssertEqual(field.placeholderString, loc("inspector.mixed"), chars)
            try type("7")
            try pressReturn()
            XCTAssertTrue(
                wc.window?.firstResponder === wc.cueList.outlineView, "\(chars): Return gives the list the keys")
            await assertEventually("\(chars): every row shows 7 s") {
                three.allSatisfy { self.cell($0, column) == "00:07.00" }
            }
            await wc.editor.undo()
            await assertEventually("\(chars): one undo gives each its own again") {
                three.map { self.cell($0, column) } == before
            }
        }
        XCTAssertEqual(beeps.count, 0)
        XCTAssertEqual(goes(), 0, "Return fired no GO")
        XCTAssertEqual(Set(wc.cueList.selectedIDs()), Set(three), "the selection stays")
    }

    /// D with three Audio cues selected: their duration is their files', so nothing opens, nothing is
    /// sent, the inspector is not brought up, no beep, and the keys stay with the list. On several
    /// Fade cues D types their one duration in the inspector, as E types a pre-wait.
    func testSeveralCuesSelectedDOnAudioCuesDoesNothing() async throws {
        let three = try await threeAudioCuesSelected(preWaits: [0, 1, 2])
        wc.setVisible(.inspector, false)
        let beeps = Counter()
        app.beep = { beeps.count += 1 }
        let sent = wire.commands.count
        let window = try XCTUnwrap(wc.window)
        XCTAssertNil(app.handleKeyDown(try key("d", code: 2, windowNumber: window.windowNumber)), "taken")
        await sync()
        XCTAssertNil(wc.cueList.editingCell)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "the keys stay with the list")
        XCTAssertFalse(wc.isVisible(.inspector), "the inspector is not brought up")
        XCTAssertEqual(wire.commands.count, sent, "nothing was sent")
        XCTAssertEqual(beeps.count, 0)
        XCTAssertEqual(Set(wc.cueList.selectedIDs()), Set(three))

        // Two Fade cues, whose duration is typed: D puts the caret in the inspector's duration field.
        let added = await wc.editor.add(.fade, after: [fade])
        let second = try XCTUnwrap(added)
        wc.cueList.selectAsUser([fade, second])
        await assertEventually("the inspector shows both fades") {
            Set(self.wc.inspector.selection) == [self.fade, second]
        }
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        try press("d", code: 2)
        XCTAssertTrue(wc.isVisible(.inspector))
        XCTAssertTrue(typingIn(wc.inspector.durationField), "a fade's duration is typed in the inspector")
        let fadesBefore = [fade, second].map { cell($0, "duration") }
        try type("4")
        try pressReturn()
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "Return gives the list the keys")
        await assertEventually("both fades show 4 s") {
            [self.fade, second].allSatisfy { self.cell($0, "duration") == "00:04.00" }
        }
        await wc.editor.undo()
        await assertEventually("one undo gives each fade its own duration") {
            [self.fade, second].map { self.cell($0, "duration") } == fadesBefore
        }
        XCTAssertEqual(beeps.count, 0)
        XCTAssertEqual(goes(), 0, "Return fired no GO")
    }

    /// O with three cues of different notes: the inspector's notes on the Basics tab take the caret;
    /// what is typed and ended with Return becomes every cue's notes, and one undo gives each its own.
    func testSeveralCuesSelectedOPutsTheCaretInTheInspectorNotesForAllOfThem() async throws {
        let three = try await threeAudioCuesSelected(notes: ["one", "two", ""])
        wc.setVisible(.inspector, false)
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        try press("o", code: 31)
        XCTAssertTrue(wc.isVisible(.inspector), "a hidden inspector is shown")
        XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, "basics")
        XCTAssertTrue(wc.window?.firstResponder === wc.inspector.notesView, "the notes take the caret")
        XCTAssertNil(wc.cueList.editingCell)
        XCTAssertEqual(wc.inspector.notesView.string, "", "the notes differ: none is shown as the text")
        XCTAssertEqual(wc.inspector.notesView.placeholder, loc("inspector.mixed"))
        XCTAssertTrue(wc.inspector.notesView.showsPlaceholder, "Mixed is drawn")
        try type("cue")
        XCTAssertFalse(wc.inspector.notesView.showsPlaceholder, "typing hides the hint")
        XCTAssertEqual(wc.inspector.notesView.string, "cue", "the hint is never part of the text")
        try pressReturn()
        XCTAssertTrue(wc.window?.firstResponder === wc.cueList.outlineView, "Return gives the list the keys")
        await assertEventually("all three hold the typed notes") { three.allSatisfy { self.notes($0) == "cue" } }
        await wc.editor.undo()
        await assertEventually("one undo gives each its own") {
            three.map { self.notes($0) ?? "" } == ["one", "two", ""]
        }
        XCTAssertEqual(goes(), 0)
        wc.cueList.selectAsUser([three[2]])
        await assertEventually("one cue shown") { self.wc.inspector.selection == [three[2]] }
        XCTAssertNil(wc.inspector.notesView.placeholder, "one cue's empty notes show no hint")
    }

    /// Show Mode: none of the editing keys edits anything or opens a field, and none goes on to beep.
    func testInShowModeTheEditingKeysDoNothing() async throws {
        try await editWorkspace()
        wc.setShowMode(true)
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        let before = store.model?.cue(cues[1])?.raw
        let sent = wire.commands.count
        for (chars, code) in [
            ("n", UInt16(45)), ("q", 12), ("o", 31), ("t", 17), ("e", 14), ("d", 2), ("w", 13), ("c", 8), ("f", 3),
        ] {
            XCTAssertNil(app.handleKeyDown(try key(chars, code: code, windowNumber: window.windowNumber)), chars)
            XCTAssertNil(wc.cueList.editingCell, chars)
            XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, chars)
        }
        await sync()
        XCTAssertEqual(wire.commands.count, sent, "nothing was sent")
        XCTAssertEqual(store.model?.cue(cues[1])?.raw, before)
        XCTAssertFalse(wc.isVisible(.inspector), "O does not bring the inspector into Show Mode")

        // Three cues selected: the keys that act on several cues do nothing either.
        let all = cues + [fade]
        wc.cueList.selectAsUser(all)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        let raws = all.map { store.model?.cue($0)?.raw }
        let sentBefore = wire.commands.count
        for (chars, code) in [("e", UInt16(14)), ("d", 2), ("w", 13), ("o", 31), ("c", 8), ("f", 3)] {
            XCTAssertNil(app.handleKeyDown(try key(chars, code: code, windowNumber: window.windowNumber)), chars)
            XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "\(chars): the list keeps the keys")
            XCTAssertFalse(wc.isVisible(.inspector), "\(chars): the inspector stays hidden")
        }
        await sync()
        XCTAssertEqual(wire.commands.count, sentBefore, "nothing was sent for the three cues")
        XCTAssertEqual(all.map { store.model?.cue($0)?.raw }, raws)
        XCTAssertEqual(goes(), 0)
    }

    /// A cue plays; its flag, continue mode and name are changed by their keys meanwhile: each edit
    /// lands, the cue keeps running, and nothing stops it.
    func testWhileACuePlaysAnEditingKeyStillEditsAndPlaybackIsNotInterrupted() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        try await space()
        await assertEventually("cue 1 plays") { self.running(self.cues[0]) }
        try await focusList(on: cues[0])
        try press("f", code: 3)
        await assertEventually { self.store.model?.cue(self.cues[0])?.raw["flagged"] == .bool(true) }
        try press("c", code: 8)
        await assertEventually {
            self.store.model?.cue(self.cues[0])?.raw["continue_mode"]?.stringValue == "auto_continue"
        }
        try press("q", code: 12)
        try assertEditing(cues[0], "name", text: "intro")
        try type("live")
        try pressReturn()
        await assertEventually("the row shows the new name") { self.cell(self.cues[0], "name") == "live" }
        try await play(0.1)
        XCTAssertTrue(running(cues[0]), "still playing")
        XCTAssertEqual(store.cueStates[cues[0]]?.state, .running)
        let stops = wire.sent.filter {
            if case .transport(_, let a) = $0 { return "\(a)".lowercased().contains("stop") } else { return false }
        }
        XCTAssertTrue(stops.isEmpty, "nothing was stopped: \(stops)")
    }

    /// The edit-duration key moved to K on the settings' Keys page: K opens the duration at once and D
    /// no longer does; the saved show file holds K.
    func testARemappedEditingKeyWorksAtOnceTheOldOneNoLongerAndTheMapIsSavedWithTheShow() async throws {
        try await editWorkspace()
        let sc = wc.settingsWindow
        let field = try XCTUnwrap(sc.keyFields[.editDuration])
        XCTAssertEqual(field.stringValue, "D")
        field.keyDown(with: try key("k", code: 40))
        await assertEventually("the field shows K") { field.stringValue == "K" }
        await assertEventually { self.app.frontKeys.editKey(for: KeyChord("k")) == .cell("duration") }
        try await focusList(on: fade)
        try press("k", code: 40)
        XCTAssertEqual(wc.cueList.editingCell?.column, "duration", "K edits the duration")
        wc.cueList.cancelCellEdit()
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        try press("d", code: 2)
        XCTAssertNil(wc.cueList.editingCell, "D no longer does")

        let path = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).openlab")
        addTeardownBlock { try? FileManager.default.removeItem(at: path) }
        guard case .success = await store.saveAs(path: path.path) else { return XCTFail("save") }
        let saved = JSONValue.parse(try String(contentsOf: path, encoding: .utf8))
        let keys = saved?["workspace"]?["settings"]?["hotkeys"]
        XCTAssertEqual(keys?["edit_duration"]?["key"]?.stringValue, "k")
        XCTAssertEqual(keys?["edit_name"]?["key"]?.stringValue, "q", "the other keys are kept")
    }

    func testReturnCommitsANumberTypedInPlace() async throws {
        try await editWorkspace()
        try press("n", code: 45)
        try type("2.5")
        XCTAssertEqual(wc.cueList.cellEditor.stringValue, "2.5", "typed into the cell")
        try pressReturn()
        assertNotEditing(committed: true)
        await assertEventually("the cell and the inspector show 2.5") {
            self.cell(self.cues[1], "number") == "2.5" && self.wc.inspector.numberField.stringValue == "2.5"
        }
        await assertTheFieldLeaves()
        try await assertAllOn(cues[1])
        XCTAssertEqual(goes(), 0, "Return does not fire GO")
    }

    func testDuplicateNumberIsRefusedAsTheInspectorDoes() async throws {
        try await editWorkspace()
        let window = try XCTUnwrap(wc.window)
        try press("n", code: 45)
        try type("1")
        try pressReturn()
        await assertEventually("the refusal is up") { window.attachedSheet != nil }
        XCTAssertTrue(sheetTexts(window).contains(loc("inspector.invalid.duplicateNumber")), "\(sheetTexts(window))")
        window.endSheet(try XCTUnwrap(window.attachedSheet))
        XCTAssertEqual(cell(cues[1], "number"), "2", "cue 2 keeps its number")
        XCTAssertEqual(store.model?.cue(cues[1])?.number, "2")
        XCTAssertEqual(store.model?.cue(cues[0])?.number, "1")
        XCTAssertNil(wc.cueList.editingCell)
    }

    func testEscCancelsTheEditWithoutABeep() async throws {
        try await editWorkspace()
        let tap = try CancelTap()
        defer { tap.restore() }
        try press("n", code: 45)
        try type("99")
        try press("\u{1B}", code: 53)
        assertNotEditing()
        // The field's editor took Esc (cancelling the edit), so it never ended up at the window, where
        // an Esc nothing handles would beep.
        XCTAssertEqual(tap.taken, 0)
        XCTAssertEqual(cell(cues[1], "number"), "2", "the old number")
        XCTAssertEqual(store.model?.cue(cues[1])?.number, "2")
        try await assertAllOn(cues[1])
    }

    func testNameEditedInPlaceFollowsIntoTheFadesDefaultName() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        try press("q", code: 12)
        try type("entrance")
        try pressReturn()
        await assertEventually("the name and the fade that follows it") {
            self.cell(self.cues[0], "name") == "entrance" && self.cell(self.fade, "name") == "fade entrance"
        }
        XCTAssertEqual(store.model?.cue(fade)?.name, "", "the fade still has its default name")
    }

    func testClearingANameRestoresTheDefault() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        try press("q", code: 12)
        try press("\u{7F}", code: 51)  // Delete: the selected text goes
        try pressReturn()
        await assertEventually("the file's name is back, and the fade follows it") {
            self.cell(self.cues[0], "name") == "a.wav" && self.store.model?.cue(self.cues[0])?.name == ""
                && self.cell(self.fade, "name") == "fade a.wav"
        }
    }

    func testEditingDoesNotMoveThePlayheadOrFireGo() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        try press("n", code: 45)
        try type("1.5")
        try pressReturn()
        await assertEventually { self.cell(self.cues[0], "number") == "1.5" }
        try press("q", code: 12)
        try type("opening")
        try pressReturn()
        await assertEventually { self.cell(self.cues[0], "name") == "opening" }
        try await assertAllOn(cues[0])
        XCTAssertEqual(wc.masthead.standbyField.stringValue, "1.5 \u{00B7} opening", "standby shows the edit, on cue 1")
        XCTAssertEqual(goes(), 0)
        for id in cues { XCTAssertFalse(running(id)) }
    }

    /// Letters, N and Q included, and Space are text in the cell: nothing fires, nothing re-opens.
    func testKeysTypedInTheCellAreTextAndFireNothing() async throws {
        try await editWorkspace()
        try press("q", code: 12)
        try press("n", code: 45)
        try press("q", code: 12)
        try press(" ", code: 49)
        XCTAssertEqual(wc.cueList.cellEditor.stringValue, "nq ")
        XCTAssertEqual(wc.cueList.editingCell?.column, "name", "N did not move the edit to the number")
        XCTAssertEqual(goes(), 0)
        try await play(0.1)
        for id in cues { XCTAssertFalse(running(id)) }
        try press("\u{1B}", code: 53)
        assertNotEditing()
    }

    func testNAndQDoNothingInShowModeOrWithoutOneHighlightedCueOrOffTheList() async throws {
        try await editWorkspace()
        let window = try XCTUnwrap(wc.window)
        wc.setShowMode(true)
        try press("n", code: 45)
        try press("q", code: 12)
        XCTAssertNil(wc.cueList.editingCell, "Show Mode locks editing")
        XCTAssertFalse(wc.cueList.beginCellEdit(cues[1], column: "name"))
        wc.setShowMode(false)
        wc.cueList.selectAsUser([cues[0], cues[1]])
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        try press("n", code: 45)
        XCTAssertNil(wc.cueList.editingCell, "two cues are highlighted")
        wc.cueList.selectAsUser([cues[1]])
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        try press("n", code: 45)
        XCTAssertNil(wc.cueList.editingCell, "the focus is in the inspector")
    }

    /// T (edit target): a cue target is typed as a cue number in the Target cell, checked as the inspector's
    /// field does (manual p. 120).
    func testTKeyEditsACueTargetAsACueNumber() async throws {
        try await editWorkspace()
        try await focusList(on: fade)
        try press("t", code: 17)
        try assertEditing(fade, "target", text: "1")
        XCTAssertEqual(wc.cueList.cellEditor.accessibilityLabel(), loc("cuelist.targetEditor.label"))
        XCTAssertEqual(wc.cueList.cellEditor.accessibilityIdentifier(), AX.cueTargetEditor)
        XCTAssertEqual(goes(), 0)
        // T typed in the open cell is text, and the cell is not reopened.
        try press("t", code: 17)
        XCTAssertEqual(wc.cueList.cellEditor.stringValue, "t")
        try press("\u{7F}", code: 51)
        try type("2")
        try pressReturn()
        assertNotEditing(committed: true)
        await assertEventually("the Fade targets cue 2, in the cell and the inspector") {
            self.store.model?.cue(self.fade)?.raw["kind"]?["target"]?.stringValue == self.cues[1].raw
                && self.cell(self.fade, "target") == "2" && self.wc.inspector.targetField.stringValue == "2"
        }
        await assertTheFieldLeaves()
        XCTAssertEqual(goes(), 0)
        // A number no cue has is refused as the inspector refuses it, and the target is kept.
        let window = try XCTUnwrap(wc.window)
        try press("t", code: 17)
        try type("99")
        try pressReturn()
        await assertEventually("the refusal is said in the inspector") {
            self.wc.inspector.messageLabel.stringValue == loc(InspectorEdit.Rejection.unknownTarget.messageKey)
        }
        XCTAssertNil(window.attachedSheet, "nothing modal: the window is not dimmed")
        assertNotEditing()
        XCTAssertEqual(cell(fade, "target"), "2")
        // Esc leaves it alone.
        try press("t", code: 17)
        try press("\u{1B}", code: 53)
        assertNotEditing()
    }

    /// With the inspector hidden its message line cannot be seen: the refusal is a sheet then, never silent.
    func testARefusedTypedTargetIsSeenWithTheInspectorHidden() async throws {
        try await editWorkspace()
        wc.setVisible(.inspector, false)
        try await focusList(on: fade)
        let window = try XCTUnwrap(wc.window)
        try press("t", code: 17)
        try type("99")
        try pressReturn()
        await assertEventually("the refusal is a sheet") { window.attachedSheet != nil }
        XCTAssertTrue(sheetTexts(window).contains(loc(InspectorEdit.Rejection.unknownTarget.messageKey)))
        window.endSheet(try XCTUnwrap(window.attachedSheet))
        XCTAssertEqual(cell(fade, "target"), "1", "the cell holds what the cue holds")
    }

    /// T on a file cue opens the file chooser; the chosen file replaces the cue's, and a cancelled
    /// chooser changes nothing.
    func testTKeyOnAFileCueChoosesAFile() async throws {
        try await editWorkspace()
        let wav = try tempFiles(["chosen.wav"])[0]
        var picked: URL?
        var asked = 0
        wc.pickFile = { _ in
            asked += 1
            return picked
        }
        let before = store.model?.cue(cues[1])?.raw["kind"]?["media"]?.stringValue
        try press("t", code: 17)
        XCTAssertEqual(asked, 0, "the chooser opens after the key is consumed, not inside it")
        await assertEventually { asked == 1 }
        XCTAssertNil(wc.cueList.editingCell, "a file target has no number to type")
        XCTAssertEqual(store.model?.cue(cues[1])?.raw["kind"]?["media"]?.stringValue, before, "cancelled")
        picked = wav
        try press("t", code: 17)
        await assertEventually { asked == 2 }
        await assertEventually {
            self.store.model?.cue(self.cues[1])?.raw["kind"]?["media"]?.stringValue == wav.standardizedFileURL.path
        }
        XCTAssertEqual(goes(), 0)
    }

    func testTKeyDoesNothingInShowModeOrOffTheListOrWithTwoCues() async throws {
        try await editWorkspace()
        let window = try XCTUnwrap(wc.window)
        var asked = 0
        wc.pickFile = { _ in
            asked += 1
            return nil
        }
        wc.setShowMode(true)
        try press("t", code: 17)
        XCTAssertEqual(asked, 0, "Show Mode locks the target")
        XCTAssertNil(wc.cueList.editingCell)
        XCTAssertFalse(wc.cueList.beginCellEdit(fade, column: "target"))
        wc.setShowMode(false)
        wc.cueList.selectAsUser([cues[0], cues[1]])
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        try press("t", code: 17)
        XCTAssertEqual(asked, 0, "two cues are highlighted")
        wc.cueList.selectAsUser([cues[1]])
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        try press("t", code: 17)
        XCTAssertEqual(asked, 0, "the focus is in the inspector")
        XCTAssertNil(wc.cueList.editingCell)
    }

    /// A cue that takes no target (a Memo) opens no editor.
    func testTKeyOnACueWithNoTargetOpensNothing() async throws {
        try await editWorkspace()
        let added = await wc.editor.add(.memo, after: [cues[1]])
        let memo = try XCTUnwrap(added)
        try await focusList(on: memo)
        try press("t", code: 17)
        XCTAssertNil(wc.cueList.editingCell)
    }

    /// The list has no type-to-select: a letter moves neither the highlight nor the playhead, the edit-target
    /// key included when it has nothing to edit (a Memo, a Network cue, anything in Show Mode), or the next GO
    /// would fire a cue the operator never chose.
    func testNoLetterKeyMovesTheSelectionOrThePlayhead() async throws {
        try await editWorkspace()
        guard case .success = await store.send(command: .setProperty(cues[0], .name("Thunder rumble"))) else {
            return XCTFail("rename")
        }
        let addedMemo = await wc.editor.add(.memo, after: [fade])
        let xylo = try XCTUnwrap(addedMemo)
        guard case .success = await store.send(command: .setProperty(xylo, .name("Xylophone"))) else {
            return XCTFail("rename")
        }
        let addedNet = await wc.editor.add(.network, after: [xylo])
        let net = try XCTUnwrap(addedNet)
        await sync()
        for id in [xylo, net] {
            try await focusList(on: id)
            try press("t", code: 17)
            try await assertAllOn(id)
            XCTAssertNil(wc.cueList.editingCell, "nothing to edit")
        }
        try await focusList(on: fade)
        try press("x", code: 7)
        try await assertAllOn(fade)
        try press("t", code: 17)
        try assertEditing(fade, "target", text: "1")
        try press("\u{1B}", code: 53)
        assertNotEditing()
        try await assertAllOn(fade)
        wc.setShowMode(true)
        for letter: (String, UInt16) in [("t", 17), ("x", 7), ("n", 45), ("q", 12)] {
            try await focusList(on: fade)
            try press(letter.0, code: letter.1)
            try await assertAllOn(fade)
            XCTAssertNil(wc.cueList.editingCell)
        }
    }

    /// A cue whose hotkey is N (a hand-edited show) while N is still the edit-number key: N edits, as
    /// every key of the map wins over a cue hotkey, and the cue does not start. Once the workspace
    /// gives the edit-number key up, N starts the cue and opens no editor.
    func testACueHotkeyOnNFiresOnlyOnceTheEditNumberKeyHasMoved() async throws {
        try await editWorkspace()
        let hotkey = try XCTUnwrap(KeyChord("n").hotkeyJSON)
        guard case .success = await store.send(command: .setProperty(cues[0], .triggers(hotkey: hotkey, enabled: true)))
        else { return XCTFail("hotkey") }
        await assertEventually { self.store.model?.cueHotkeys.isEmpty == false }
        try press("n", code: 45)
        XCTAssertEqual(wc.cueList.editingCell?.column, "number", "N is the workspace's edit-number key")
        try press("\u{1B}", code: 53)
        try await play(0.1)
        XCTAssertFalse(running(cues[0]), "the cue's hotkey yields to the key map")

        try await store.setHotkeys(#"{"edit_number":null}"#)
        await assertEventually { self.app.frontKeys.editKey(for: KeyChord("n")) == nil }
        try await focusList(on: cues[1])
        try press("n", code: 45)
        XCTAssertNil(wc.cueList.editingCell)
        await assertEventually("the hotkey's cue runs") { self.running(self.cues[0]) }
        try press("q", code: 12)
        XCTAssertEqual(wc.cueList.editingCell?.column, "name", "Q still edits")
    }

    /// The playhead moves while the cell is open: the highlight holds, the edit lands on the cue it was
    /// begun for, and the highlight follows once it ends.
    func testTheEditLandsOnItsCueWhileThePlayheadMoves() async throws {
        try await editWorkspace()
        try press("n", code: 45)
        try type("7")
        try await moveElsewhere(to: fade)
        await assertEventually { self.store.playheads[self.list] == self.fade }
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[1]], "held while the cell is open")
        XCTAssertEqual(wc.cueList.editingCell?.id, cues[1])
        try pressReturn()
        await assertEventually { self.store.model?.cue(self.cues[1])?.number == "7" }
        XCTAssertNotEqual(store.model?.cue(fade)?.number, "7")
        try await assertAllOn(fade)
    }

    func testACueDeletedDuringTheEditGivesANoticeAndDropsIt() async throws {
        try await editWorkspace()
        let window = try XCTUnwrap(wc.window)
        try press("n", code: 45)
        try type("8")
        guard case .success = await store.send(command: .removeCue(cues[1])) else { return XCTFail("remove") }
        await assertEventually("the edit was dropped, with a notice") {
            self.wc.cueList.editingCell == nil && window.attachedSheet != nil
        }
        XCTAssertTrue(sheetTexts(window).contains(loc("cuelist.edit.cueGone")), "\(sheetTexts(window))")
        window.endSheet(try XCTUnwrap(window.attachedSheet))
    }

    // MARK: Default names of cues that act on another

    /// An unnamed Fade, Stop and the rest are named after the cue they act on, on every surface: list,
    /// standby, Find, the inspector (a hint over an empty field) and the editor over the cell.
    func testAnUnnamedFadeIsNamedAfterItsTargetEverywhere() async throws {
        try await editWorkspace()
        try await focusList(on: fade)
        XCTAssertEqual(cell(fade, "name"), "fade intro")
        XCTAssertEqual(wc.masthead.standbyField.stringValue, "3 \u{00B7} fade intro")
        XCTAssertEqual(wc.inspector.nameField.stringValue, "", "nothing is stored")
        XCTAssertEqual(wc.inspector.nameField.placeholderString, "fade intro")
        wc.setFindQuery("fade intro")
        XCTAssertEqual(wc.find.matches, [fade])
        try press("q", code: 12)
        XCTAssertEqual(wc.cueList.cellEditor.stringValue, "", "the editor starts empty for an unnamed cue")
        XCTAssertEqual(wc.cueList.cellEditor.placeholderString, "fade intro")
        try pressReturn()
        await settle()
        XCTAssertEqual(store.model?.cue(fade)?.name, "", "Return on the untouched cell writes nothing back")
        // Stop Target When Done changes it.
        guard
            case .success = await store.send(
                command: .setProperty(fade, .kindFields(["stop_target_when_done": .bool(true)])))
        else { return XCTFail("kind") }
        await assertEventually { self.cell(self.fade, "name") == "fade and stop intro" }
    }

    func testAnUnnamedStopCueIsNamedAfterItsTarget() async throws {
        try await editWorkspace()
        let added = await wc.editor.add(.stop, after: [fade])
        let stop = try XCTUnwrap(added)
        guard case .success = await store.send(command: .setProperty(stop, .target(cues[1]))) else {
            return XCTFail("target")
        }
        await assertEventually("named after cue 2, whose name is its file's") {
            self.cell(stop, "name") == "stop b.wav"
        }
    }

    /// N or Q on a row scrolled out of sight scrolls it into view: the editor is never off screen.
    func testTheEditorOpensOnAScrolledAwayRow() async throws {
        try await editWorkspace()
        let more = await wc.editor.addFiles(try tempFiles((0..<83).map { "x\($0).wav" }), parent: nil, index: 0)
        XCTAssertEqual(more.count, 83)
        try await focusList(on: cues[1])
        let ov = wc.cueList.outlineView
        try XCTUnwrap(wc.window).setFrame(NSRect(x: 0, y: 0, width: 1400, height: 500), display: true)
        try XCTUnwrap(wc.window).contentView?.layoutSubtreeIfNeeded()
        ov.scrollRowToVisible(0)
        let row = ov.row(forItem: try XCTUnwrap(wc.cueList.node(cues[1])))
        XCTAssertFalse(ov.visibleRect.intersects(ov.rect(ofRow: row)), "the row is scrolled away")
        try press("n", code: 45)
        XCTAssertEqual(wc.cueList.editingCell?.id, cues[1])
        // The list can be one row tall on a small screen (CI: 40 pt in this window), so part of the
        // editor in view is what a row scrolled to can promise.
        XCTAssertTrue(ov.visibleRect.intersects(wc.cueList.cellEditor.frame), "the editor is on screen")
    }

    /// A letter held with fn is not the plain key (an arrow key carries fn).
    func testALetterHeldWithFnDoesNotOpenAnEditor() async throws {
        try await editWorkspace()
        let window = try XCTUnwrap(wc.window)
        let event = try key("n", code: 45, [.function], windowNumber: window.windowNumber)
        if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
        XCTAssertNil(wc.cueList.editingCell)
    }

    // MARK: Typing while the playhead moves

    /// A playhead move from outside while a name is typed in the inspector: the highlight and the
    /// inspector stay, so the typing keeps its focus and Space types instead of firing GO. Once the
    /// typing ends the name goes to its cue and the highlight follows the playhead.
    func testAPlayheadMoveWhileTypingKeepsTheFocusAndSpaceDoesNotGo() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let field = wc.inspector.nameField
        XCTAssertTrue(window.makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.insertText("half typed", replacementRange: editor.selectedRange())
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]], "the selection stays")
        XCTAssertTrue(field.currentEditor() === editor, "still typing")
        let space = try key(" ", code: 49)
        XCTAssertTrue(app.handleKeyDown(space) === space, "Space goes to the field")
        await settle()
        try await play(0.1)
        XCTAssertEqual(goes(), 0, "no GO")
        for id in cues { XCTAssertFalse(running(id)) }
        XCTAssertEqual(editor.string, "half typed")
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]])
        // The typing ends (Return, Tab, a click away).
        window.makeFirstResponder(nil)
        try await assertAllOn(cues[2])
        await assertEventually("the name went to its own cue") {
            self.store.model?.cue(self.cues[0])?.name == "half typed"
        }
        XCTAssertNotEqual(store.model?.cue(cues[2])?.name, "half typed")
    }

    /// Typing left half done in the popped-out inspector holds the main list no longer once the operator is
    /// back in the main window: the selection follows the playhead there as it does after a click away from
    /// a docked field.
    func testWithTheInspectorPoppedOutHalfTypedTheMainWindowKeyFollowsThePlayhead() async throws {
        try await threeCues()
        wc.popOutInspector(present: false)
        let popped = try XCTUnwrap(wc.inspectorWindow?.window)
        let field = wc.inspector.nameField
        XCTAssertTrue(popped.makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.insertText("half typed", replacementRange: editor.selectedRange())
        let main = try XCTUnwrap(wc.window)
        wc.keyWindow = { [weak main] in main }
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        await assertEventually { self.wc.cueList.selectedIDs() == [self.cues[2]] }
    }

    /// The same with the inspector popped out into its own window, the key one: the typing there holds the
    /// main list's selection, so the field keeps its text and focus and Space does not GO.
    func testWithTheInspectorPoppedOutAPlayheadMoveWhileTypingKeepsTheFocusAndSpaceDoesNotGo() async throws {
        try await threeCues()
        wc.popOutInspector(present: false)
        let popped = try XCTUnwrap(wc.inspectorWindow?.window)
        app.keyWindow = { popped }
        app.isTextEditing = { (popped.firstResponder as? NSText)?.isEditable == true }
        let field = wc.inspector.nameField
        XCTAssertTrue(field.window === popped)
        XCTAssertTrue(popped.makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.insertText("half typed", replacementRange: editor.selectedRange())
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]], "the selection stays")
        XCTAssertTrue(field.currentEditor() === editor, "still typing")
        XCTAssertTrue(popped.firstResponder === editor, "the field keeps the focus")
        let space = try key(" ", code: 49, windowNumber: popped.windowNumber)
        XCTAssertTrue(app.handleKeyDown(space) === space, "Space goes to the field")
        await settle()
        try await play(0.1)
        XCTAssertEqual(goes(), 0, "no GO")
        for id in cues { XCTAssertFalse(running(id)) }
        XCTAssertEqual(editor.string, "half typed")
        XCTAssertNotEqual(store.model?.cue(cues[0])?.name, "half typed", "nothing committed yet")
        // The typing ends: the name goes to its own cue and the selection follows the playhead.
        popped.makeFirstResponder(nil)
        await assertEventually("the selection followed") { self.wc.cueList.selectedIDs() == [self.cues[2]] }
        await assertEventually("the name went to its own cue") {
            self.store.model?.cue(self.cues[0])?.name == "half typed"
        }
        XCTAssertNotEqual(store.model?.cue(cues[2])?.name, "half typed")
    }

    /// The same in the inspector's notes.
    func testAPlayheadMoveWhileTypingNotesKeepsTheSelection() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let notes = wc.inspector.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        notes.insertText("cue line", replacementRange: notes.selectedRange())
        try await moveElsewhere(to: cues[1])
        await assertEventually { self.store.playheads[self.list] == self.cues[1] }
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]])
        XCTAssertTrue(window.firstResponder === notes)
        window.makeFirstResponder(nil)
        try await assertAllOn(cues[1])
        await assertEventually { self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "cue line" }
    }

    // MARK: A gesture while the playhead moves

    /// The inspector tab, as a click on it shows it.
    private func showTab(_ id: String) { wc.inspector.tabView.selectTabViewItem(withIdentifier: id) }

    private func kind(_ id: ModelID) -> JSONValue? { store.model?.cue(id)?.raw["kind"] }

    /// Commands sent for cue `id` since the last `forgetSent`.
    private func commands(on id: ModelID) -> Int {
        wire.commands.filter { $0.json["id"]?.stringValue == id.raw }.count
    }

    /// The playhead moved off cue 1 and the highlight has stayed for the gesture.
    private func assertHeldOnFirstCue(playheadOn head: ModelID, line: UInt = #line) async {
        await assertEventually("the playhead moved", line: line) { self.store.playheads[self.list] == head }
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]], "held", line: line)
        XCTAssertEqual(wc.inspector.cueForEdit?.id, cues[0], "the inspector stays on the cue", line: line)
    }

    /// The whole of a fader drag lands on the cue it started on, and the highlight follows at the end.
    func testAFaderDragStaysOnItsCueWhileThePlayheadMoves() async throws {
        try await threeCues()
        let p = wc.inspector.audioLevels
        wire.forgetSent()
        p.beginGesture()
        p.fader.doubleValue = -6
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        p.fader.doubleValue = -12
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        p.endGesture()
        await assertEventually("the drag's cue took all of it") {
            self.kind(self.cues[0])?["levels"]?["master_db"]?.doubleValue == -12
        }
        try await assertAllOn(cues[1])
        XCTAssertEqual(commands(on: cues[1]), 0, "no edit went to the other cue")
    }

    /// A press in the level matrix can become a drag at any moment until the button is up.
    func testALevelMatrixDragStaysOnItsCueWhileThePlayheadMoves() async throws {
        try await threeCues()
        let matrix = wc.inspector.audioLevels.matrix
        let window = try XCTUnwrap(wc.window)
        let master = matrix.rect(of: .master)
        let start = NSPoint(x: master.midX, y: master.midY)
        func event(_ type: NSEvent.EventType, _ p: NSPoint) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: matrix.convert(p, to: nil), modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        wire.forgetSent()
        matrix.mouseDown(with: try event(.leftMouseDown, start))
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        // The view is flipped: down the screen is a larger y, and quieter.
        matrix.mouseDragged(with: try event(.leftMouseDragged, NSPoint(x: start.x, y: start.y + 40)))
        matrix.mouseUp(with: try event(.leftMouseUp, NSPoint(x: start.x, y: start.y + 40)))
        await assertEventually("the drag's cue took it") {
            self.kind(self.cues[0])?["levels"]?["master_db"]?.doubleValue == -10
        }
        try await assertAllOn(cues[1])
        XCTAssertEqual(commands(on: cues[1]), 0)
    }

    /// A trim is sent only when the handle is let go: it must go to the cue it was dragged on.
    func testAWaveformTrimDragStaysOnItsCueWhileThePlayheadMoves() async throws {
        try await threeCues()
        let wave = wc.inspector.timeLoops.waveform
        await assertEventually { wave.duration != nil }
        wave.frame = NSRect(x: 0, y: 0, width: 600, height: 100)
        wire.forgetSent()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0)))
        wave.drag(toX: wave.scale.x(0.3))
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        wave.endDrag()
        await assertEventually("the drag's cue took it") {
            abs((self.kind(self.cues[0])?["start_time"]?.doubleValue ?? 0) - 0.3) < 0.01
        }
        try await assertAllOn(cues[1])
        XCTAssertEqual(commands(on: cues[1]), 0)
    }

    /// What a system-provided menu item reports: AppKit refuses the fn flag on an item an app makes.
    private final class FnMenuItem: NSMenuItem {
        override var keyEquivalentModifierMask: NSEvent.ModifierFlags {
            get { .function }
            set {}
        }
    }

    /// A menu item whose key equivalent needs the fn key (macOS adds such items itself) is not the
    /// plain key: that key can still be recorded, and still fires.
    func testAMenuItemNeedingTheFnKeyDoesNotTakeThePlainKey() async throws {
        try await threeCues()
        let menu = NSMenu()
        menu.addItem(FnMenuItem(title: "fn key", action: nil, keyEquivalent: "j"))
        let chords: @MainActor () -> Set<KeyChord> = { HotkeyRules.menuChords(in: menu) }
        wc.inspector.menuChords = chords
        app.menuChords = chords
        // A new cue's hotkey is unticked: ticked first, then the key typed.
        guard case .success = await store.send(command: .setProperty(cues[0], .triggers(hotkey: nil, enabled: true)))
        else { return XCTFail("tick") }
        XCTAssertTrue(wc.inspector.record(KeyChord("j")), wc.inspector.messageLabel.stringValue)
        await assertEventually("recorded") {
            self.store.model?.cue(self.cues[0])?.raw["triggers"]?["hotkey"]?["key"]?.stringValue == "j"
        }
        XCTAssertNil(app.handleKeyDown(try key("j", code: 38)), "the key goes to the cue's hotkey")
        try await play(0.1)
        await assertEventually("the cue runs") { running(cues[0]) }
    }

    /// fn-F is not F: the recorder does not take it for F, and a cue with hotkey F does not run; the
    /// key goes on to the menus. Keys that always carry the fn flag still count.
    func testAKeyHeldWithFnIsNotThePlainKey() async throws {
        try await threeCues()
        let fnJ = try key("j", code: 38, [.function])
        let recorder = wc.inspector.hotkeyField
        showTab("triggers")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(recorder))
        wire.forgetSent()
        recorder.keyDown(with: fnJ)
        await sync()
        await settle()
        XCTAssertEqual(commands(on: cues[0]), 0, "the recorder took nothing")
        XCTAssertTrue(wc.inspector.record(KeyChord("j")), wc.inspector.messageLabel.stringValue)
        await assertEventually("recorded") {
            self.store.model?.cue(self.cues[0])?.raw["triggers"]?["hotkey"]?["key"]?.stringValue == "j"
        }
        XCTAssertTrue(app.handleKeyDown(fnJ) === fnJ, "the key passes on")
        try await play(0.1)
        await sync()
        await settle()
        XCTAssertFalse(running(cues[0]), "the cue does not run")
        XCTAssertNotNil(KeyChord(event: try downArrow), "an arrow carries the flag and is still a key")
    }

    /// The system's own items vary by macOS: an unmodified key among them would be refused as a hotkey
    /// and never fire, and this names it.
    func testTheMenuBarTakesNoUnmodifiedKey() {
        let unmodified = HotkeyRules.currentMenuChords().filter { $0.mask == 0 }.map(\.key)
        XCTAssertEqual(unmodified, [])
    }

    /// A key being recorded for a cue goes to that cue.
    func testAHotkeyBeingRecordedStaysOnItsCueWhileThePlayheadMoves() async throws {
        try await threeCues()
        let recorder = wc.inspector.hotkeyField
        showTab("triggers")
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(recorder))
        XCTAssertTrue(wc.window?.firstResponder === recorder)
        wire.forgetSent()
        try await moveElsewhere(to: cues[2])
        await assertHeldOnFirstCue(playheadOn: cues[2])
        recorder.keyDown(with: try key("j", code: 38))
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, "", "the key was not refused")
        XCTAssertTrue(wc.window?.firstResponder === wc.cueList.outlineView, "the keys go back to the list")
        await assertEventually("recorded on its own cue") {
            self.store.model?.cue(self.cues[0])?.raw["triggers"]?["hotkey"]?["key"]?.stringValue == "j"
        }
        try await assertAllOn(cues[2])
        XCTAssertEqual(commands(on: cues[2]), 0)
    }

    /// Stands in for a control that tracks the mouse inside its `mouseDown` (a checkbox, a slider, a
    /// table row), as driving a real one needs a real mouse: the press goes through the window.
    private final class TrackingView: NSView {
        var whileTracking: () -> Void = {}
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
        override func mouseDown(with event: NSEvent) { whileTracking() }
    }

    /// A press on a `TrackingView`, from the run loop as a real event comes (a nested loop does not
    /// run the main queue from inside a main-queue job, and so not this test's own Tasks).
    private func pressOnTrackingView(whileTracking: @escaping () -> Void) async throws {
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        let content = try XCTUnwrap(window.contentView)
        // Away from the window's edges, which track a resize until a real mouse-up.
        let view = TrackingView(frame: NSRect(x: content.bounds.midX, y: content.bounds.midY, width: 20, height: 20))
        content.addSubview(view)
        defer { view.removeFromSuperview() }
        view.whileTracking = whileTracking
        let point = content.convert(NSPoint(x: view.frame.midX, y: view.frame.midY), to: nil)
        guard content.hitTest(point) === view else { return XCTFail("the press would land elsewhere") }
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            RunLoop.main.perform(inModes: [.common]) {
                MainActor.assumeIsolated {
                    let down = NSEvent.mouseEvent(
                        with: .leftMouseDown, location: point, modifierFlags: [], timestamp: 0,
                        windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)
                    if let down { window.sendEvent(down) } else { XCTFail("no event") }
                }
                done.resume()
            }
        }
    }

    /// Runs the main queue as a control's tracking loop does, until `done` or a long deadline.
    private func track(until done: () -> Bool) {
        let deadline = Date(timeIntervalSinceNow: 20)
        while !done(), Date() < deadline {
            RunLoop.main.run(mode: .eventTracking, before: Date(timeIntervalSinceNow: 0.01))
        }
    }

    /// A checkbox acts when the button comes up: pressed on cue 1, it must not flag the cue the
    /// playhead moved to meanwhile.
    func testACheckboxHeldDownStaysOnItsCueWhileThePlayheadMoves() async throws {
        try await threeCues()
        wire.forgetSent()
        let moved = Counter()
        Task {
            try await moveElsewhere(to: cues[2])
            moved.count = 1
        }
        var heldOn: [ModelID] = []
        try await pressOnTrackingView { [self] in
            track { moved.count == 1 }
            heldOn = wc.cueList.selectedIDs()
            wc.inspector.flaggedCheck.performClick(nil)  // the mouse-up
        }
        XCTAssertEqual(moved.count, 1)
        XCTAssertEqual(heldOn, [cues[0]], "held while the button is down")
        await assertEventually("flagged its own cue") {
            self.store.model?.cue(self.cues[0])?.raw["flagged"] == .bool(true)
        }
        try await assertAllOn(cues[2])
        XCTAssertEqual(commands(on: cues[2]), 0)
    }

    /// A drag whose release never came (its view was taken away under it) must not hold for good:
    /// the next press ends it.
    func testTheNextPressEndsAGestureWhoseReleaseNeverCame() async throws {
        try await threeCues()
        wc.inspector.audioLevels.beginGesture()
        try await moveElsewhere(to: cues[2])
        await assertHeldOnFirstCue(playheadOn: cues[2])
        try await pressOnTrackingView {}
        try await assertAllOn(cues[2])
    }

    /// Opens `menu` for real (no mouse: the menu is closed from code), from the run loop as a real
    /// press does (`pressOnTrackingView`), runs `body` while it tracks, and returns when it has
    /// closed; `chosen` runs where a chosen item's action does, on the way out of the tracking. A
    /// timer closes it if `body` never finishes.
    private func whileOpen(
        _ menu: NSMenu, in view: NSView, chosen: @escaping @MainActor @Sendable () -> Void = {},
        _ body: @escaping @MainActor @Sendable () async throws -> Void
    ) async {
        nonisolated(unsafe) let menu = menu
        nonisolated(unsafe) let view = view
        nonisolated(unsafe) let finished = Counter()
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            RunLoop.main.perform(inModes: [.common]) {
                MainActor.assumeIsolated {
                    Task { @MainActor in
                        do { try await body() } catch { XCTFail("while the menu is open: \(error)") }
                        finished.count = 1
                        menu.cancelTracking()
                    }
                    let watchdog = Task { @MainActor in
                        try? await Task.sleep(nanoseconds: 30_000_000_000)
                        if !Task.isCancelled { menu.cancelTracking() }
                    }
                    menu.popUp(positioning: nil, at: .zero, in: view)
                    watchdog.cancel()
                    chosen()
                }
                done.resume()
            }
        }
        XCTAssertEqual(finished.count, 1, "the engine's updates apply while a menu is open")
    }

    /// An inspector popup acts when its menu closes: the choice goes to the cue it was opened on.
    func testAPopupMenuStaysOnItsCueWhileThePlayheadMoves() async throws {
        try await threeCues()
        wire.forgetSent()
        let popup = wc.inspector.continuePopup
        let menu = try XCTUnwrap(popup.menu)
        let choose: @MainActor @Sendable () -> Void = {
            popup.selectItem(at: 1)
            XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
        }
        await whileOpen(menu, in: popup, chosen: choose) { [self] in
            try await moveElsewhere(to: cues[2])
            await assertHeldOnFirstCue(playheadOn: cues[2])
        }
        await assertEventually("set on its own cue") {
            self.store.model?.cue(self.cues[0])?.raw["continue_mode"]?.stringValue
                == InspectorViewController.continueModes[1]
        }
        try await assertAllOn(cues[2])
        XCTAssertEqual(commands(on: cues[2]), 0)
    }

    // MARK: The row menu acts on what it was opened on

    private func rowMenu(on id: ModelID) -> NSMenu {
        let menu = NSMenu()
        wc.cueList.prepareRowMenu(menu, row: wc.cueList.outlineView.row(forItem: wc.cueList.node(id)))
        return menu
    }

    private func item(_ item: CueRowMenu.Item, in menu: NSMenu) throws -> NSMenuItem {
        try XCTUnwrap(menu.items.first { $0.tag == CueRowMenu.Item.allCases.firstIndex(of: item) })
    }

    /// Right-click running cue 1; the playhead moves while the menu is open; Panic fades cue 1, the
    /// cue the menu was opened on, and no other; the highlight then follows the playhead.
    func testRowMenuPanicAfterThePlayheadMoves() async throws {
        try await threeCues()
        try await space()
        await assertEventually { running(cues[0]) }
        let menu = rowMenu(on: cues[0])
        await sync()
        await whileOpen(menu, in: wc.cueList.outlineView) { [self] in
            try await moveElsewhere(to: cues[2])
            await assertHeldOn(cues[0], playheadOn: cues[2])
        }
        wire.forgetSent()
        wc.cueList.rowCommand(try item(.panic, in: menu))
        await assertEventually("cue 1 fades out and stops") {
            try? await self.play(0.5)
            return !self.running(self.cues[0]) && self.store.cueStates[self.cues[0]]?.state.isActive != true
        }
        let panicked = wire.sent.compactMap { m -> ModelID? in
            if case .transport(_, .panicCue(let c)) = m { return c }
            return nil
        }
        XCTAssertEqual(panicked.first, cues[0])
        XCTAssertFalse(panicked.contains(cues[2]))
        try await assertAllOn(cues[2])
    }

    private func assertHeldOn(_ id: ModelID, playheadOn head: ModelID, line: UInt = #line) async {
        await assertEventually("the playhead moved", line: line) { self.store.playheads[self.list] == head }
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [id], "held", line: line)
    }

    /// Delete removes the cue the menu was opened on; the highlight and the playhead, which have
    /// moved elsewhere, stay where they are.
    func testRowMenuDeleteAfterThePlayheadMoves() async throws {
        try await threeCues()
        let menu = rowMenu(on: cues[0])
        try await moveElsewhere(to: cues[2])
        try await assertAllOn(cues[2])
        wc.cueList.rowDelete(try item(.delete, in: menu))
        await assertEventually { self.wc.cueList.roots.count == 2 }
        XCTAssertNil(wc.cueList.node(cues[0]), "the right-clicked cue went")
        await sync()
        await settle()
        try await assertAllOn(cues[2])
    }

    /// Load, Preview, Copy, Paste and Cut, each with the selection moved after the menu opened.
    func testRowMenuOtherCommandsAfterThePlayheadMoves() async throws {
        try await threeCues()
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        addTeardownBlock { @MainActor in pasteboard.releaseGlobally() }
        wc.editor.pasteboard = pasteboard
        wc.cueList.pasteboard = pasteboard
        var menu = rowMenu(on: cues[0])
        try await moveElsewhere(to: cues[2])
        try await assertAllOn(cues[2])
        wc.cueList.rowCommand(try item(.load, in: menu))
        await assertEventually("Load") { self.status(self.cues[0], 1) == loc("cue.state.loaded") }
        XCTAssertNil(status(cues[2], 1))
        wc.cueList.rowCommand(try item(.preview, in: menu))
        await assertEventually("Preview") { self.store.previewing == [self.cues[0]] }
        // A second Preview on a cue being previewed does nothing (QLab check V3).
        wc.cueList.rowCommand(try item(.preview, in: menu))
        await sync()
        XCTAssertEqual(store.previewing, [cues[0]], "the preview plays on")
        _ = await store.transport(.stopPreview(cue: cues[0]))
        await assertEventually("Preview stopped") { self.store.previewing.isEmpty }
        wc.cueList.rowCopy(try item(.copy, in: menu))
        await assertEventually("Copy") { pasteboard.string(forType: CueEditor.pasteType) != nil }
        let copied = try XCTUnwrap(JSONValue.parse(try XCTUnwrap(pasteboard.string(forType: CueEditor.pasteType))))
        XCTAssertEqual(copied["cues"]?.arrayValue?.first?["id"]?.stringValue, cues[0].raw)
        wc.cueList.rowPaste(try item(.paste, in: menu))
        await assertEventually("Paste goes after it") { self.wc.cueList.roots.count == 4 }
        XCTAssertEqual(wc.cueList.roots[0].id, cues[0])
        XCTAssertEqual(wc.cueList.roots[2].id, cues[1], "the copy is between cue 1 and cue 2")
        // The list shows the copy before paste's reply; paste then selects it, which moves the playhead.
        try await assertAllOn(wc.cueList.roots[1].id)
        menu = rowMenu(on: cues[0])
        try await moveElsewhere(to: cues[2])
        try await assertAllOn(cues[2])
        wc.cueList.rowCut(try item(.cut, in: menu))
        await assertEventually("Cut") { self.wc.cueList.node(self.cues[0]) == nil }
        XCTAssertNotNil(wc.cueList.node(cues[2]))
        try await assertAllOn(cues[2])
    }

    // MARK: The keys after the selection moves

    private var downArrow: NSEvent {
        get throws { try key(String(UnicodeScalar(NSDownArrowFunctionKey)!), code: 125, [.numericPad, .function]) }
    }

    /// Focus in the level matrix stays there when GO moves to a cue that shows it too, so the arrows
    /// go on moving the matrix's selected cell and nothing beeps.
    func testFocusInTheLevelMatrixSurvivesGoAndTheArrowKeysStillAct() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        let panel = wc.inspector.audioLevels
        showTab("levels")
        XCTAssertTrue(window.makeFirstResponder(panel.matrix))
        let beeps = Counter()
        app.beep = { beeps.count += 1 }
        try await space()
        try await assertAllOn(cues[1])
        XCTAssertTrue(window.firstResponder === panel.matrix)
        let before = panel.cellLabel.stringValue
        window.sendEvent(try XCTUnwrap(app.handleKeyDown(try downArrow)))
        XCTAssertNotEqual(panel.cellLabel.stringValue, before, "the matrix took the key")
        XCTAssertEqual(beeps.count, 0)
    }

    /// When the next cue does not show the focused control, the list takes the keys: Down moves the
    /// highlight rather than driving nothing.
    func testFocusOnAControlTheNextCueHidesGoesToTheList() async throws {
        try await threeCues()
        let made = await wc.editor.add(.group)
        let group = try XCTUnwrap(made)
        await sync()
        click(cues[0])
        try await assertAllOn(cues[0])
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("levels")
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.audioLevels.matrix))
        XCTAssertTrue(window.firstResponder === wc.inspector.audioLevels.matrix)
        try await moveElsewhere(to: group)
        await assertEventually { self.wc.cueList.selectedIDs() == [group] }
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
        window.sendEvent(try XCTUnwrap(app.handleKeyDown(try downArrow)))
        await assertEventually("Down moved the highlight") { self.wc.cueList.selectedIDs() != [group] }
    }

    /// Hiding the sidebar while a control in it has the focus hands the keys to the list: Down moves the
    /// highlight rather than driving nothing.
    func testHidingTheSidebarWithFocusInItGivesTheKeysToTheList() async throws {
        try await threeCues()
        click(cues[0])
        try await assertAllOn(cues[0])
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        wc.setVisible(.sidebar, true)
        XCTAssertTrue(window.makeFirstResponder(wc.sidebar.listTable))
        wc.setVisible(.sidebar, false)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "the keys went to the list")
        window.sendEvent(try XCTUnwrap(app.handleKeyDown(try downArrow)))
        await assertEventually("Down moved the highlight") { self.wc.cueList.selectedIDs() != [self.cues[0]] }
    }

    /// Typing ended by a selection the app changes: the list takes the keys, not the window.
    func testASelectionThatEndsTypingLeavesTheKeysWithTheList() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        click(cues[1])
        try await assertAllOn(cues[1])
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
    }

    // MARK: The menu bar and the keys act on the selection at the moment they are used

    /// The menu bar's actions, on this test's app controller (let go in tearDown with the app).
    private var menuBarDelegate: AppDelegate?
    private var menuBar: AppDelegate {
        if let menuBarDelegate { return menuBarDelegate }
        let delegate = AppDelegate()
        delegate.appController = app
        menuBarDelegate = delegate
        return delegate
    }

    private func panicked() -> [ModelID] {
        wire.sent.compactMap { m -> ModelID? in
            if case .transport(_, .panicCue(let c)) = m { return c }
            return nil
        }
    }

    /// A menu is open on cue 1 while the playhead moves to `head`; `action` is what the chosen item
    /// runs, where an item's action runs (no real menu bar: opening one needs a real mouse).
    private func chooseFromOpenMenu(
        afterPlayheadMovesTo head: ModelID, _ action: @escaping @MainActor @Sendable () -> Void
    ) async throws {
        click(cues[0])
        try await assertAllOn(cues[0])
        let menu = NSMenu()
        menu.addItem(withTitle: "item", action: nil, keyEquivalent: "")
        await whileOpen(menu, in: wc.cueList.outlineView, chosen: action) { [self] in
            try await moveElsewhere(to: head)
            await assertHeldOn(cues[0], playheadOn: head)
        }
    }

    func testMainMenuDeleteAfterThePlayheadMoves() async throws {
        try await threeCues()
        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in menuBar.deleteCues(nil) }
        await assertEventually { self.wc.cueList.roots.count == 2 }
        XCTAssertNil(wc.cueList.node(cues[0]), "the cue highlighted when the menu was used went")
        XCTAssertNotNil(wc.cueList.node(cues[2]))
        await sync()
        await settle()
        try await assertAllOn(cues[2])
    }

    func testMainMenuTransportAfterThePlayheadMoves() async throws {
        try await threeCues()
        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in
            app.perform(.loadSelected)
        }
        await assertEventually("Load Selected") { self.status(self.cues[0], 1) == loc("cue.state.loaded") }
        XCTAssertNil(status(cues[2], 1))
        try await space()
        await assertEventually { running(cues[2]) }
        wire.forgetSent()
        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[1]) { [self] in
            app.perform(.panicSelected)
        }
        await assertEventually("Panic Selected") { !self.panicked().isEmpty }
        XCTAssertEqual(panicked(), [cues[0]])
    }

    func testMainMenuOtherEditsAfterThePlayheadMoves() async throws {
        try await threeCues()
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        addTeardownBlock { @MainActor in pasteboard.releaseGlobally() }
        wc.editor.pasteboard = pasteboard
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        func index(_ id: ModelID) -> Int? { wc.cueList.roots.firstIndex { $0.id == id } }

        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in menuBar.copyCues(nil) }
        await assertEventually("Copy") { pasteboard.string(forType: CueEditor.pasteType) != nil }
        let copied = try XCTUnwrap(JSONValue.parse(try XCTUnwrap(pasteboard.string(forType: CueEditor.pasteType))))
        XCTAssertEqual(copied["cues"]?.arrayValue?.first?["id"]?.stringValue, cues[0].raw)

        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in menuBar.pasteCues(nil) }
        await assertEventually("Paste") { self.wc.cueList.roots.count == 4 }
        XCTAssertEqual(index(cues[1]), 2, "the copy is right after cue 1")
        await assertEventually("the copy is selected") {
            self.wc.cueList.selectedIDs() == [self.wc.cueList.roots[1].id]
        }

        let item = NSMenuItem(title: "", action: nil, keyEquivalent: "")
        item.representedObject = NewCueKind.memo.rawValue
        nonisolated(unsafe) let memo = item
        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in menuBar.newCue(memo) }
        await assertEventually("New cue") { self.wc.cueList.roots.count == 5 }
        XCTAssertEqual(index(cues[0]), 0)
        XCTAssertEqual(wc.cueList.roots[1].cue.kindType, "memo", "the new cue is right after cue 1")
        await assertEventually("the new cue is selected") {
            self.wc.cueList.selectedIDs() == [self.wc.cueList.roots[1].id]
        }

        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in menuBar.moveCuesDown(nil) }
        await assertEventually("Move Down") { index(self.cues[0]) == 1 }
        XCTAssertEqual(index(cues[2]), 4)

        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in menuBar.deleteNumbers(nil) }
        await assertEventually("Delete Numbers") { self.store.model?.cue(self.cues[0])?.number == nil }
        XCTAssertNotNil(store.model?.cue(cues[2])?.number)

        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in menuBar.cutCues(nil) }
        await assertEventually("Cut") { self.wc.cueList.node(self.cues[0]) == nil }
        XCTAssertNotNil(wc.cueList.node(cues[2]))
    }

    /// The renumber dialog names the cues selected when it opened, whatever moves while it is up.
    func testRenumberDialogAfterThePlayheadMoves() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        wc.promptRenumber()
        await assertEventually("the dialog") { window.attachedSheet != nil }
        let sheet = try XCTUnwrap(window.attachedSheet)
        func field(_ view: NSView) -> NSTextField? {
            if let f = view as? NSTextField, f.accessibilityIdentifier() == "renumber-start" { return f }
            return view.subviews.lazy.compactMap(field).first
        }
        try XCTUnwrap(field(try XCTUnwrap(sheet.contentView))).stringValue = "10"
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        window.endSheet(sheet, returnCode: .alertFirstButtonReturn)
        await assertEventually("renumbered its own cue") { self.store.model?.cue(self.cues[0])?.number == "10" }
        XCTAssertEqual(store.model?.cue(cues[2])?.number, "3")
    }

    /// A key acts on what was highlighted when it was pressed: a playhead update already queued ahead
    /// of the key's work moves the highlight first, with the screen not yet showing it. The list is
    /// detached so that update can be put in that place.
    func testASelectedKeyActsOnTheCueHighlightedWhenItWasPressed() async throws {
        try await threeCues()
        try await space()
        click(cues[0])
        try await assertAllOn(cues[0])
        await assertEventually { running(cues[0]) }
        wc.cueList.sub = nil
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        wire.forgetSent()
        let queued = Task { @MainActor in
            self.wc.cueList.handle(.runtime(cues: [], playheads: [self.list]))
        }
        XCTAssertNil(app.handleKeyDown(try key("s", code: 1)), "S is Panic Selected")
        await queued.value
        await assertEventually("Panic Selected") { !self.panicked().isEmpty }
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[2]], "the update did come in between")
        XCTAssertEqual(panicked(), [cues[0]])
    }

    /// The list shown has its playhead's cue highlighted (the playhead and selection stay together).
    func testAnotherListShowsItsPlayheadHighlighted() async throws {
        try await threeCues()
        let other: ModelID = "00000000-0000-0000-0000-0000000000c1"
        let cue: ModelID = "00000000-0000-0000-0000-0000000000c2"
        var memo = try XCTUnwrap(NewCueKind.memo.cueJSON(id: cue, patch: nil))
        memo.set("name", .string("Elsewhere"))
        guard
            let add = Command.transaction([
                .addCueList(id: other, name: "Other", index: 1), .addCue(memo, list: other, parent: nil, index: 0),
            ]), case .success = await store.send(command: add),
            case .success = await store.transport(.setPlayhead(list: other, cue: cue))
        else { return XCTFail("other") }
        await sync()
        wc.cueList.showList(other)
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [cue], "standby and highlight agree after switching list")
        XCTAssertEqual(wc.inspector.cueForEdit?.id, cue)
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standbyText(cue))
        XCTAssertEqual(status(cue, 0), loc("cue.playhead"))
    }

    /// The masthead's notes of the standing-by cue are being typed and the playhead moves from
    /// outside: the field keeps its focus and text, and Space types a space instead of firing GO.
    func testAPlayheadMoveWhileTypingMastheadNotesKeepsTheFocusAndSpaceDoesNotGo() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("half", in: window)
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        XCTAssertTrue(window.firstResponder === notes, "still typing")
        XCTAssertEqual(notes.string, "half")
        XCTAssertEqual(wc.masthead.cueID, cues[0], "the masthead keeps the cue being typed for")
        try typeKeys(" g typed", in: window)  // Space and a letter: no GO, no hotkey
        await settle()
        try await play(0.1)
        XCTAssertEqual(goes(), 0, "no GO")
        for id in cues { XCTAssertFalse(running(id)) }
        XCTAssertEqual(store.playheads[list], cues[2], "standby unchanged")
        XCTAssertEqual(notes.string, "half g typed", "Space and the letter landed in the text")
        window.makeFirstResponder(nil)
        await assertEventually("the whole text went to the cue it was typed for") {
            self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "half g typed"
        }
    }

    /// Return ends the typing, as Escape does: the notes save and the masthead shows the cue now
    /// standing by.
    func testReturnInMastheadNotesEndsTypingAndShowsTheNewStandbyCue() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("for one", in: window)
        try await moveElsewhere(to: cues[1])
        await assertEventually { self.store.playheads[self.list] == self.cues[1] }
        XCTAssertEqual(wc.masthead.cueID, cues[0])
        try typeKeys("\r", in: window, code: 36)
        XCTAssertFalse(window.firstResponder === notes, "Return ended the typing")
        try await assertAllOn(cues[1])
        XCTAssertEqual(wc.masthead.cueID, cues[1])
        await assertEventually { self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "for one" }
    }

    /// Types `text` as key events through the app's key path and the window to its first responder.
    private func typeKeys(_ text: String, in window: NSWindow, code: UInt16 = 0) throws {
        for ch in text {
            let c = String(ch)
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: c, charactersIgnoringModifiers: c,
                    isARepeat: false, keyCode: c == " " ? 49 : code))
            if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
        }
    }

    /// Typing ends (here a click away): the notes go to the cue they were typed for and the
    /// masthead then shows the new standby cue.
    func testMastheadNotesTypedDuringAPlayheadMoveSaveToTheirOwnCue() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        notes.insertText("for one", replacementRange: notes.selectedRange())
        try await moveElsewhere(to: cues[1])
        await assertEventually { self.store.playheads[self.list] == self.cues[1] }
        XCTAssertEqual(wc.masthead.cueID, cues[0])
        window.makeFirstResponder(nil)
        try await assertAllOn(cues[1])
        XCTAssertEqual(wc.masthead.cueID, cues[1])
        XCTAssertEqual(notes.string, "", "the new standby cue's own notes")
        await assertEventually("the notes went to the cue they were typed for") {
            self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "for one"
        }
        XCTAssertNotEqual(store.model?.cue(cues[1])?.raw["notes"]?.stringValue, "for one")
    }

    // MARK: Selection moves in one step (#840)

    /// What the window shows at the end of every turn of the main run loop (a turn is at most one frame
    /// drawn) and after every change the store delivers, until `finish`.
    @MainActor
    private final class Frames<T> {
        var seen: [T] = []
        private var observer: CFRunLoopObserver?
        private var sub: AnyCancellable?
        init(store: WorkspaceStore, read: @escaping @MainActor () -> T) {
            observer = CFRunLoopObserverCreateWithHandler(nil, CFRunLoopActivity.beforeWaiting.rawValue, true, 0) {
                [weak self] _, _ in
                MainActor.assumeIsolated { self?.seen.append(read()) }
            }
            CFRunLoopAddObserver(CFRunLoopGetMain(), observer, .commonModes)
            sub = store.changes.sink { [weak self] _ in MainActor.assumeIsolated { self?.seen.append(read()) } }
        }
        func finish() -> [T] {
            if let observer { CFRunLoopRemoveObserver(CFRunLoopGetMain(), observer, .commonModes) }
            observer = nil
            sub = nil
            return seen
        }
    }

    /// S1: Q1 selected; a press in Q2's playhead column moves the highlight, the playhead arrow and the
    /// masthead to Q2 (the press runs the table's own mouse tracking: its release is queued first).
    func testAPressInThePlayheadColumnMovesHighlightArrowAndMastheadToThatCue() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        // A press in the playhead column is a plain click on the row (the table's own tracking, which no
        // unit test can drive; the status-click scenario presses it for real).
        click(cues[1])
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[1]], "the highlight moved to the row")
        try await assertAllOn(cues[1])
        XCTAssertEqual(wc.inspector.selection, [cues[1]])
    }

    /// S4: with 200 cues, a click and an arrow key draw the highlight and show the cue in the inspector in
    /// the call itself, before any engine answer: nothing in the selection path waits for the playhead's
    /// round trip (measured on this list: 9 ms a click, 4 ms an arrow press with the redraw, the engine's
    /// echo 18 to 28 ms later).
    func testASelectionAmong200CuesIsDrawnAndInspectedBeforeTheEnginesEcho() async throws {
        wc.cueList.isLeftButtonDown = { false }
        try XCTUnwrap(wc.window).makeKeyAndOrderFront(nil)
        cues = await wc.editor.addFiles(try tempFiles((0..<200).map { "f\($0).wav" }), parent: nil, index: 0)
        XCTAssertEqual(cues.count, 200)
        await sync()
        // The engine's own head, not the one shown ahead of it: until the engine has the add's move, its
        // answer and echo are still on their way, and a stalled runner can lose them to a reconnect, which
        // puts the head back on the engine's (the first cue) under the clicks below.
        await assertEventually("the engine has the move to the last cue") {
            self.wc.cueList.nodeCount == 200 && self.store.engineHeads[self.list] == self.cues[199]
                && self.store.playheads[self.list] == self.cues[199]
        }
        let drawn = { (id: ModelID) -> [ModelID] in
            self.wc.cueList.roots.map(\.id).filter { self.status($0, 0) == loc("cue.playhead") && $0 == id }
        }
        click(cues[10])
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[10]], "the highlight is on the row when the click returns")
        XCTAssertEqual(wc.inspector.selection, [cues[10]], "and the inspector shows the cue")
        XCTAssertEqual(drawn(cues[10]), [cues[10]], "and the playhead arrow is drawn on it, before the engine's echo")
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standbyText(cues[10]), "and the masthead names it")
        wc.cueList.selectAdjacent(by: 1)
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[11]])
        XCTAssertEqual(wc.inspector.selection, [cues[11]])
        XCTAssertEqual(drawn(cues[11]), [cues[11]], "an arrow press moves the arrow in the same turn")
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standbyText(cues[11]))
        try await assertAllOn(cues[11])
    }

    /// S4: a move the engine never makes (Show Mode, a failure) is drawn at once and then taken back, with
    /// the arrow, the masthead and the selection all back on the engine's playhead.
    func testAPlayheadShownAheadOfTheEngineSnapsBackWhenTheMoveIsRefused() async throws {
        try await threeCues()
        let first = cues[0]
        store.showPlayheadAhead(list: list, cue: cues[2])
        XCTAssertEqual(status(cues[2], 0), loc("cue.playhead"), "drawn ahead of the engine")
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standbyText(cues[2]))
        store.playheadAnswered(list: list, seq: nil)
        XCTAssertEqual(store.playheads[list], first, "the engine's own playhead is back")
        XCTAssertNotEqual(status(cues[2], 0), loc("cue.playhead"))
        XCTAssertEqual(status(first, 0), loc("cue.playhead"))
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standbyText(first))
        try await assertAllOn(first)
    }

    /// The engine refuses a move to a cue no longer in the list (a delete came first): its refusal is
    /// the real answer, and the arrow goes back to the engine's head. A move open on another list does
    /// not hold this one back.
    func testARefusedMoveSnapsBackWhileAnotherListHasAMoveOpen() async throws {
        try await threeCues()
        let gone = cues[2]
        wc.cueList.selectAsUser([gone])
        await wc.editor.deleteSelection()
        await assertEventually("the cue is gone") { self.wc.cueList.node(gone) == nil }
        await sync()
        let other = ModelID("another-list")
        store.showPlayheadAhead(list: other, cue: cues[0])
        store.showPlayheadAhead(list: list, cue: gone)
        let seq = try answerSeq(await store.transport(.setPlayhead(list: list, cue: gone)))
        store.playheadAnswered(list: list, seq: seq)
        await assertEventually("back on the engine's head") {
            self.store.playheads[self.list] == self.store.engineHeads[self.list]
        }
        XCTAssertNotEqual(store.engineHeads[list], gone, "the engine did not move the playhead to a deleted cue")
        XCTAssertNotEqual(store.playheads[list], gone)
        XCTAssertEqual(store.playheads[other], cues[0], "the other list's move is still open")
        store.playheadAnswered(list: other, seq: nil)
    }

    /// The runtime `seq` a transport answer names.
    private func answerSeq(_ result: Result<OkBody, EngineError>) throws -> UInt64 {
        guard case .success(let ok) = result, case .transport(let seq)? = ok.data else {
            XCTFail("the transport was not answered with a seq: \(result)")
            throw CancellationError()
        }
        return seq
    }

    /// Two moves in a row (Down, Down) within one round trip: the echo of the first does not pull the
    /// arrow or the masthead back off the second.
    func testTheEchoOfAnEarlierMoveDoesNotPullTheArrowBackOffALaterOne() async throws {
        try await threeCues()
        store.showPlayheadAhead(list: list, cue: cues[1])
        store.showPlayheadAhead(list: list, cue: cues[2])
        let first = try answerSeq(await store.transport(.setPlayhead(list: list, cue: cues[1])))
        await assertEventually("the first move's echo is in") { self.store.engineHeads[self.list] == self.cues[1] }
        XCTAssertEqual(store.playheads[list], cues[2], "still shown on the second")
        XCTAssertEqual(status(cues[2], 0), loc("cue.playhead"))
        XCTAssertNil(status(cues[1], 0), "the first row's arrow is gone")
        XCTAssertEqual(wc.masthead.standbyField.stringValue, try standbyText(cues[2]))
        store.playheadAnswered(list: list, seq: first)
        XCTAssertEqual(store.playheads[list], cues[2], "one move is still open")
        let second = try answerSeq(await store.transport(.setPlayhead(list: list, cue: cues[2])))
        store.playheadAnswered(list: list, seq: second)
        await assertEventually("the engine is on the second") { self.store.engineHeads[self.list] == self.cues[2] }
        XCTAssertEqual(store.playheads[list], cues[2])
    }

    /// The last move answered before the engine's echo of it is in (the answer and the echo travel
    /// separately): the arrow stays on it until the store has the `runtime` messages up to the answer's
    /// `seq`, and an earlier echo among them does not pull it back.
    func testALateEchoOfTheLastMoveDoesNotSnapTheArrowBackToTheEnginesOldHead() async throws {
        try await threeCues()
        let before = store.engineHeads[list]
        XCTAssertNotEqual(before, cues[1])
        store.showPlayheadAhead(list: list, cue: cues[2])
        // As if the answer named the `seq` of two echoes still on their way.
        store.playheadAnswered(list: list, seq: store.runtimeSeq + 2)
        XCTAssertEqual(store.playheads[list], cues[2], "the arrow stays on the move the engine accepted")
        guard case .success = await store.transport(.setPlayhead(list: list, cue: cues[1])) else {
            return XCTFail("set_playhead")
        }
        await assertEventually("the first echo is in") { self.store.engineHeads[self.list] == self.cues[1] }
        XCTAssertEqual(store.playheads[list], cues[2], "an echo before the answer's seq does not pull it back")
        guard case .success = await store.transport(.setPlayhead(list: list, cue: cues[2])) else {
            return XCTFail("set_playhead")
        }
        await assertEventually("the echo is in") { self.store.engineHeads[self.list] == self.cues[2] }
        XCTAssertEqual(store.playheads[list], cues[2])
    }

    /// A move the engine only warns about (its cue was deleted) is answered with a `seq` the store
    /// already has: the arrow goes back to the engine's head at once, with no wait for an echo.
    func testAMoveTheEngineOnlyWarnsAboutSnapsBackWhenItsAnswerArrives() async throws {
        try await threeCues()
        let gone = cues[2]
        wc.cueList.selectAsUser([gone])
        await wc.editor.deleteSelection()
        await assertEventually("the cue is gone") { self.wc.cueList.node(gone) == nil }
        await sync()
        store.showPlayheadAhead(list: list, cue: gone)
        let seq = try answerSeq(await store.transport(.setPlayhead(list: list, cue: gone)))
        await assertEventually("the store has the answer's seq") { self.store.runtimeSeq >= seq }
        store.playheadAnswered(list: list, seq: seq)
        XCTAssertEqual(store.playheads[list], store.engineHeads[list], "back in the same turn as the answer")
        XCTAssertNotEqual(store.playheads[list], gone)
    }

    /// Lock playhead to selection off: a press in a row's playhead column puts the highlight, the arrow
    /// and the masthead on that row, and the next GO fires it (QLab 5 manual p. 91).
    func testWithTheLockOffAPressInThePlayheadColumnMovesThePlayheadAndGoFiresThere() async throws {
        try await threeCues()
        guard case .success = await store.send(command: .setSwitch(.lockPlayhead, false)) else {
            return XCTFail("setting")
        }
        await assertEventually("the lock is off") { self.store.isOn(.lockPlayhead) == false }
        let ov = wc.cueList.outlineView
        let row = ov.row(forItem: try XCTUnwrap(wc.cueList.node(cues[2])))
        // What a press does: the column's hook first, then the row click.
        try XCTUnwrap(ov as? CueOutlineView).onStatusPress?(row)
        click(cues[2])
        try await assertAllOn(cues[2])
        try await space()
        await assertEventually { running(cues[2]) }
        XCTAssertFalse(running(cues[0]), "and not the cue the arrow left")
    }

    /// S5: Q1 selected, Delete: Q2 is selected in the turn that draws the removal, and no frame between
    /// the list and the inspector shows nothing selected.
    func testDeletingTheSelectedCueSelectsTheNextAtOnceWithNoEmptyFrame() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        let frames = Frames(store: store) { (self.wc.cueList.selectedIDs(), self.wc.inspector.selection) }
        await wc.editor.deleteSelection()
        await assertEventually("Q1 is gone and Q2 selected") {
            self.wc.cueList.node(self.cues[0]) == nil && self.wc.cueList.selectedIDs() == [self.cues[1]]
        }
        await sync()
        let seen = frames.finish()
        XCTAssertFalse(seen.isEmpty)
        XCTAssertFalse(seen.contains { $0.0.isEmpty }, "a frame showed no row selected: \(seen)")
        XCTAssertFalse(seen.contains { $0.1.isEmpty }, "a frame showed no cue in the inspector: \(seen)")
        XCTAssertEqual(wc.inspector.selection, [cues[1]])
        XCTAssertEqual(wc.masthead.cueID, cues[1])
    }

    /// S6: then Undo: Q1 is back and Q2 stays selected (QLab 5 does not move the selection back).
    func testUndoingTheDeleteBringsTheCueBackAndLeavesTheNextSelected() async throws {
        try await editWorkspace()
        try await focusList(on: cues[0])
        await wc.editor.deleteSelection()
        await assertEventually {
            self.wc.cueList.node(self.cues[0]) == nil && self.wc.cueList.selectedIDs() == [self.cues[1]]
        }
        let frames = Frames(store: store) { (self.wc.cueList.selectedIDs(), self.wc.inspector.selection) }
        await wc.editor.undo()
        await assertEventually("Q1 is back") { self.wc.cueList.node(self.cues[0]) != nil }
        await sync()
        let seen = frames.finish()
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[1]])
        XCTAssertEqual(wc.inspector.selection, [cues[1]])
        XCTAssertTrue(seen.allSatisfy { $0.0 == [cues[1]] && $0.1 == [cues[1]] }, "the selection never moved: \(seen)")
    }

    /// S7: notes typed in the masthead and ended with Return: the field shows the new text from then on,
    /// never the old text again before the engine's change arrives.
    func testReturnInTheMastheadNotesNeverShowsTheOldTextAgain() async throws {
        try await threeCues()
        guard case .success = await store.send(command: .setProperty(cues[0], .notes("old"))) else {
            return XCTFail("notes")
        }
        await assertEventually { self.wc.masthead.notesView.string == "old" }
        let window = try XCTUnwrap(wc.window)
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        notes.selectAll(nil)
        try typeKeys("new", in: window)
        XCTAssertEqual(notes.string, "new")
        let frames = Frames(store: store) { self.wc.masthead.notesView.string }
        try typeKeys("\r", in: window, code: 36)
        XCTAssertFalse(window.firstResponder === notes, "Return ended the typing")
        XCTAssertEqual(notes.string, "new", "the field shows the new text at once")
        await assertEventually("the cue holds the new notes") {
            self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "new"
        }
        await sync()
        for _ in 0..<20 { await Task.yield() }
        let seen = frames.finish()
        XCTAssertFalse(seen.contains("old"), "the old text flashed back: \(seen)")
        XCTAssertEqual(notes.string, "new")
    }

    // MARK: Typing in the masthead goes on after a command takes the text

    /// Save, and every edit command, sends the notes typed so far; the focus stays, and what is typed
    /// next must reach the cue as well.
    func testMastheadNotesTypedAfterASaveAreSavedToo() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("one", in: window)
        let saved = await wc.commitPendingEdits()
        XCTAssertTrue(saved)
        await assertEventually { self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "one" }
        XCTAssertTrue(window.firstResponder === notes, "the focus stays")
        try typeKeys(" two", in: window)
        window.makeFirstResponder(nil)
        await assertEventually("every character reached the cue") {
            self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "one two"
        }
    }

    /// The same with the playhead moving meanwhile: the masthead keeps the cue being typed for, and
    /// shows the new standby cue only when the typing ends.
    func testMastheadNotesTypedAfterASaveStayOnTheirCueWhenThePlayheadMoves() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("one", in: window)
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        let saved = await wc.commitPendingEdits()
        XCTAssertTrue(saved)
        XCTAssertEqual(wc.masthead.cueID, cues[0], "still the cue being typed for")
        XCTAssertEqual(notes.string, "one")
        try typeKeys("xyz", in: window)
        window.makeFirstResponder(nil)
        await assertEventually("saved to the cue it was typed for") {
            self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "onexyz"
        }
        XCTAssertEqual(store.model?.cue(cues[2])?.raw["notes"]?.stringValue ?? "", "")
        XCTAssertEqual(wc.masthead.cueID, cues[2])
    }

    func testTabInMastheadNotesEndsTyping() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("half", in: window)
        try typeKeys("\t", in: window, code: 48)
        XCTAssertFalse(window.firstResponder === notes, "Tab ended the typing")
        await assertEventually("saved, with no tab character") {
            self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "half" && notes.string == "half"
        }
    }

    /// Return with no selection change to follow: the arrow keys work straight away.
    func testReturnInMastheadNotesLeavesTheKeysWithTheList() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(wc.masthead.notesView))
        try typeKeys("note", in: window)
        try typeKeys("\r", in: window, code: 36)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
        window.sendEvent(try XCTUnwrap(app.handleKeyDown(try downArrow)))
        try await assertAllOn(cues[1])
    }

    // MARK: Notes the engine refuses or that are not delivered: a sheet with Copy Text, nothing held

    private let tooLongNotes = String(repeating: "x", count: 64 * 1024 + 1)

    /// Copy Text puts the text on a pasteboard of this test's own.
    private func notesPasteboard() -> NSPasteboard {
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        wc.notesPasteboard = board
        return board
    }

    /// Two characters by key, then a paste past the engine's 64 KiB limit.
    private func typeTooLong(into view: NSTextView) throws {
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(view))
        try typeKeys("ab", in: window)
        view.insertText(tooLongNotes, replacementRange: view.selectedRange())
    }

    /// The panel names the cue (unless `cue` is nil) and says the notes were not saved; it never takes
    /// the keys. Copy Text puts `text` on the pasteboard and closes it.
    private func answerNotice(
        _ board: NSPasteboard, containing reason: String, cue: String? = "1.wav", text: String,
        file: StaticString = #filePath, line: UInt = #line
    ) async throws {
        await assertEventually("a panel", file: file, line: line) { !NotesNoticePanel.open.isEmpty }
        let panel = try XCTUnwrap(NotesNoticePanel.open.last?.panel, file: file, line: line)
        XCTAssertTrue(
            (panel as? NSPanel)?.becomesKeyOnlyIfNeeded == true, "never key on its own", file: file, line: line)
        XCTAssertFalse(panel.isKeyWindow, file: file, line: line)
        let said = sheetText(panel)
        XCTAssertTrue(said.contains("not saved"), said, file: file, line: line)
        XCTAssertTrue(said.contains(reason), said, file: file, line: line)
        if let cue { XCTAssertTrue(said.contains(cue), "names the cue: \(said)", file: file, line: line) }
        XCTAssertTrue(pressButton(loc("alert.copyText"), in: panel), file: file, line: line)
        await assertEventually("the panel closed", file: file, line: line) { NotesNoticePanel.open.isEmpty }
        XCTAssertEqual(board.string(forType: .string), text, "Copy Text", file: file, line: line)
    }

    /// Nothing is held: the fields show what the cue holds, and Save and Show Mode work.
    private func assertNothingHeld(file: StaticString = #filePath, line: UInt = #line) async {
        XCTAssertEqual(wc.masthead.notesView.string, "", file: file, line: line)
        XCTAssertEqual(wc.inspector.notesView.string, "", file: file, line: line)
        let ok = await wc.commitPendingEdits()
        XCTAssertTrue(ok, "Save is not blocked", file: file, line: line)
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode, "Show Mode is not blocked", file: file, line: line)
    }

    func testMastheadNotesTheEngineRefusesGiveANoticeWithCopyTextAndHoldNothing() async throws {
        try await threeCues()
        let board = notesPasteboard()
        try typeTooLong(into: wc.masthead.notesView)
        try typeKeys("\r", in: try XCTUnwrap(wc.window), code: 36)
        try await answerNotice(board, containing: "longer than", text: "ab" + tooLongNotes)
        await assertEventually { self.wc.masthead.notesView.string == "" }
        await assertNothingHeld()
    }

    func testInspectorNotesTheEngineRefusesGiveANoticeWithCopyTextAndHoldNothing() async throws {
        try await threeCues()
        let board = notesPasteboard()
        try typeTooLong(into: wc.inspector.notesView)
        try typeKeys("\t", in: try XCTUnwrap(wc.window), code: 48)
        try await answerNotice(board, containing: "longer than", text: "ab" + tooLongNotes)
        await assertEventually { self.wc.inspector.notesView.string == "" }
        await assertNothingHeld()
    }

    func testMastheadNotesThatCouldNotBeSentGiveANotice() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.masthead.notesView))
        try typeKeys("short", in: window)
        store.client.stop()
        try typeKeys("\r", in: window, code: 36)
        try await answerNotice(board, containing: "could not reach", text: "short")
    }

    func testInspectorNotesThatCouldNotBeSentGiveANotice() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.notesView))
        try typeKeys("short", in: window)
        store.client.stop()
        try typeKeys("\r", in: window, code: 36)
        try await answerNotice(board, containing: "could not reach", text: "short")
    }

    private func deleteCueElsewhere(_ id: ModelID) async {
        let other = Rig(engine: engine, workspace: doc)
        guard await other.connect(),
            let remove = Command.transaction([.removeCue(id)]),
            case .success = await other.store.send(command: remove)
        else { return XCTFail("delete elsewhere") }
        other.client.stop()
        await assertEventually { self.store.model?.cue(id) == nil }
    }

    /// The cue is deleted (from another client) while its notes are typed in the masthead.
    func testMastheadNotesTypedForACueDeletedMeanwhileGiveANotice() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.masthead.notesView))
        try typeKeys("lost", in: window)
        await deleteCueElsewhere(cues[0])
        try typeKeys("\r", in: window, code: 36)
        try await answerNotice(board, containing: "was deleted", cue: nil, text: "lost")
    }

    /// The same for the inspector's notes.
    func testInspectorNotesTypedForACueDeletedMeanwhileGiveANotice() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.notesView))
        try typeKeys("lost", in: window)
        await deleteCueElsewhere(cues[0])
        window.makeFirstResponder(nil)
        try await answerNotice(board, containing: "was deleted", cue: nil, text: "lost")
    }

    /// Notes refused with the playhead moved meanwhile: afterwards the standby line and selection
    /// are on the playhead, and Save and Show Mode work.
    func testNotesRefusedWithThePlayheadMovedLeaveTheStandbyOnThePlayhead() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let window = try XCTUnwrap(wc.window)
        try typeTooLong(into: wc.masthead.notesView)
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        window.makeFirstResponder(nil)
        try await answerNotice(board, containing: "longer than", text: "ab" + tooLongNotes)
        try await assertAllOn(cues[2])
        XCTAssertEqual(wc.masthead.cueID, cues[2])
        let ok = await wc.commitPendingEdits()
        XCTAssertTrue(ok, "Save is not blocked")
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode, "Show Mode is not blocked")
    }

    /// A refusal arriving in Show Mode raises no panel, no modal and no sheet: the footer has the message and
    /// the log the message and the text.
    func testANotesRefusalInShowModeRaisesNothingAndIsLogged() async throws {
        try await threeCues()
        _ = notesPasteboard()
        wc.setShowMode(true)
        await wc.editor.reportNotesNotSaved(
            of: cues[0], text: "typed text", .engine(code: .commandRefused, message: "too big"))
        XCTAssertNil(wc.window?.attachedSheet, "no sheet")
        XCTAssertTrue(NotesNoticePanel.open.isEmpty, "no panel")
        XCTAssertNil(NSApp.modalWindow, "nothing modal")
        XCTAssertTrue(wc.footer.noticeLabel.stringValue.contains(NotesKeeper.fileName))
        XCTAssertTrue(
            store.logEntries.contains { $0.message.contains("not saved") && $0.message.contains("typed text") })
    }

    /// Notes the engine could not read (not a refusal it explains) → the notice is in plain words, never the
    /// engine's parser text.
    func testNotesTheEngineCouldNotReadAreToldInPlainWords() async throws {
        try await threeCues()
        var notices: [NotesNotice] = []
        wc.editor.notesNotSaved = { notices.append($0) }
        await wc.editor.reportNotesNotSaved(
            of: cues[0], text: "typed", .engine(code: .badRequest, message: "not valid protocol JSON: missing field"))
        let message = try XCTUnwrap(notices.first?.message)
        XCTAssertTrue(message.contains(loc("error.common.other")), message)
        XCTAssertFalse(message.contains("protocol"), message)
    }

    /// Save with notes the engine refuses still being typed: the sheet, the typing ends and the field
    /// shows what the cue holds; a Return after it raises no second notice.
    func testSaveWithMastheadNotesTheEngineRefusesEndsTheTypingAfterOneNotice() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let window = try XCTUnwrap(wc.window)
        try typeTooLong(into: wc.masthead.notesView)
        let ok = await wc.commitPendingEdits()
        XCTAssertTrue(ok, "Save goes on")
        try await answerNotice(board, containing: "longer than", text: "ab" + tooLongNotes)
        XCTAssertEqual(wc.masthead.notesView.string, "")
        XCTAssertFalse(window.firstResponder === wc.masthead.notesView, "the typing ended")
        try typeKeys("\r", in: window, code: 36)
        await sync()
        XCTAssertTrue(NotesNoticePanel.open.isEmpty, "no second notice")
    }

    /// Notes being typed while another typed edit is invalid: the notice says so and Save stops.
    func testMastheadNotesWithAnInvalidTypedEditGiveANoticeAndSaveStops() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.preWaitField))
        try typeKeys("zz", in: window)  // not a time: invalid when committed
        wc.masthead.notesView.string = "typed"
        wc.masthead.textDidBeginEditing(Notification(name: NSText.didBeginEditingNotification))
        let ok = await wc.commitPendingEdits()
        XCTAssertFalse(ok, "Save stops")
        try await answerNotice(board, containing: "not valid", cue: nil, text: "typed")
    }

    /// Close with refused notes still being typed: the panel comes up and Close goes on without anyone
    /// answering it; the window closing leaves the panel, whose Copy Text still works.
    func testCloseWithNotesTheEngineRefusesGoesOnAndTheNoticeOutlivesTheWindow() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let alerts = ScriptedAlerts()
        alerts.saveChoices = [.dontSave]
        app.alerts = alerts
        try typeTooLong(into: wc.masthead.notesView)
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed, "Close goes on")
        XCTAssertNil(app.windows[doc], "the window is gone")
        try await answerNotice(board, containing: "longer than", text: "ab" + tooLongNotes)
    }

    /// The inspector's notes, the same on Close.
    func testCloseWithInspectorNotesTheEngineRefusesGoesOnAndTheNoticeStays() async throws {
        try await threeCues()
        let board = notesPasteboard()
        let alerts = ScriptedAlerts()
        alerts.saveChoices = [.dontSave]
        app.alerts = alerts
        try typeTooLong(into: wc.inspector.notesView)
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed, "Close goes on")
        try await answerNotice(board, containing: "longer than", text: "ab" + tooLongNotes)
    }

    /// Text typed in a box that still has the caret goes to the engine once as Close, Quit or Show Mode takes
    /// it: sent twice, a refusal is told twice.
    func testTypedTextIsSentOnceWhenACloseTakesIt() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        for (view, text) in [(wc.inspector.notesView as NSView, "note"), (wc.inspector.nameField, "name")] {
            let before = wire.commands.count
            XCTAssertTrue(window.makeFirstResponder(view))
            (window.firstResponder as? NSTextView)?.insertText(text, replacementRange: NSRange(location: 0, length: 0))
            let taken = await wc.commitPendingEdits()
            XCTAssertTrue(taken)
            XCTAssertEqual(wire.commands.count, before + 1, text)
        }
        XCTAssertEqual(store.model?.cue(cues[0])?.raw["notes"]?.stringValue, "note")
    }

    /// With the notice up, Space is still GO and the panel is not key.
    func testGoStillFiresWithTheNotesNoticeUp() async throws {
        try await threeCues()
        _ = notesPasteboard()
        try typeTooLong(into: wc.masthead.notesView)
        try typeKeys("\r", in: try XCTUnwrap(wc.window), code: 36)
        await assertEventually("the notice is up") { !NotesNoticePanel.open.isEmpty }
        try await space()
        XCTAssertEqual(goes(), 1, "GO fired")
        XCTAssertEqual(NotesNoticePanel.open.count, 1)
        XCTAssertFalse(try XCTUnwrap(NotesNoticePanel.open.first).panel.isKeyWindow)
    }

    /// Asking for Show Mode with refused notes still being typed enters it: no sheet, no panel, and the
    /// footer and the log carry the notice.
    func testShowModeWithNotesTheEngineRefusesEntersAndLogsTheNotice() async throws {
        try await threeCues()
        _ = notesPasteboard()
        try typeTooLong(into: wc.masthead.notesView)
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertTrue(NotesNoticePanel.open.isEmpty)
        XCTAssertTrue(wc.footer.noticeLabel.stringValue.contains(NotesKeeper.fileName))
        XCTAssertTrue(store.logEntries.contains { $0.message.contains("not saved") })
        let kept = try String(contentsOf: NotesKeeper.folder.appendingPathComponent(NotesKeeper.fileName))
        XCTAssertTrue(kept.contains("ab" + tooLongNotes), "the whole text, past 4000 characters, is in the file")
        let label = wc.footer.noticeLabel
        XCTAssertTrue(label.stringValue.contains(NotesKeeper.fileName), "the footer names the file")
        XCTAssertTrue(label.toolTip?.contains(NotesKeeper.folder.path) == true, "the tooltip has the path")
        wc.window?.layoutIfNeeded()
        XCTAssertLessThanOrEqual(
            label.attributedStringValue.size().width, label.frame.width, "the file name is drawn, not cut off")
    }

    /// The notice in Edit Mode names the file, and the file has the whole text.
    func testTheNotesNoticeNamesTheFileThatHoldsTheWholeText() async throws {
        try await threeCues()
        _ = notesPasteboard()
        try typeTooLong(into: wc.masthead.notesView)
        try typeKeys("\r", in: try XCTUnwrap(wc.window), code: 36)
        await assertEventually("the notice is up") { !NotesNoticePanel.open.isEmpty }
        let panel = try XCTUnwrap(NotesNoticePanel.open.last?.panel)
        XCTAssertTrue(sheetText(panel).contains(NotesKeeper.fileName))
        let kept = try String(contentsOf: NotesKeeper.folder.appendingPathComponent(NotesKeeper.fileName))
        XCTAssertTrue(kept.contains("ab" + tooLongNotes))
    }

    // MARK: Loading a list: the highlight goes with the playhead

    private func setPlayheads() -> Int {
        wire.sent.filter { if case .transport(_, .setPlayhead) = $0 { return true } else { return false } }.count
    }

    /// A show as it opens: the playhead's cue is highlighted and in the inspector, nothing is sent,
    /// and the first Down goes to the next row.
    func testOpeningAShowHighlightsThePlayheadCue() async throws {
        wire.forgetSent()
        doc = try await engine.open("Three")
        await assertEventually { self.app.windows[self.doc]?.cueList.roots.count == 3 }
        cues = wc.cueList.roots.map(\.id)
        try await assertAllOn(cues[0])
        XCTAssertEqual(wc.inspector.cueForEdit?.id, cues[0])
        XCTAssertEqual(setPlayheads(), 0, "opening moves nothing")
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        window.sendEvent(try XCTUnwrap(app.handleKeyDown(try downArrow)))
        try await assertAllOn(cues[1])
    }

    func testAnEmptyListOpensWithNothingHighlighted() async throws {
        XCTAssertEqual(wc.cueList.selectedIDs(), [])
        XCTAssertNil(wc.inspector.cueForEdit)
        XCTAssertEqual(wc.inspector.emptyLabel.stringValue, loc("inspector.empty"))
        XCTAssertEqual(wc.masthead.standbyField.stringValue, loc("masthead.standby.none"))
    }

    /// A reload in Show Mode highlights the same way and edits nothing.
    func testAReloadInShowModeHighlightsThePlayheadCueAndSendsNothing() async throws {
        try await threeCues()
        wc.setShowMode(true)
        await assertEventually { self.store.document?.showMode == true }
        wc.cueList.sub = nil
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        wire.forgetSent()
        wc.cueList.handle(.reset)
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[2]])
        await settle()
        XCTAssertEqual(setPlayheads(), 0)
    }

    /// A snapshot after a reconnect that moved the playhead: the highlight and the inspector follow.
    func testAReconnectThatMovedThePlayheadFollows() async throws {
        try await threeCues()
        wire.dropConnections()
        await assertEventually { self.store.connectionState != .connected }
        try await moveElsewhere(to: cues[2])
        await assertEventually("back and following") {
            await self.sessionScheduler.fire()
            return self.store.connectionState == .connected && self.wc.cueList.selectedIDs() == [self.cues[2]]
        }
        try await assertAllOn(cues[2])
        XCTAssertEqual(wc.inspector.cueForEdit?.id, cues[2])
    }

    /// A lagged client's resync arrives as the same reset: here with typing under way, which holds it.
    func testAResyncThatMovedThePlayheadFollowsOnceTypingEnds() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        wc.cueList.sub = nil
        try await moveElsewhere(to: cues[2])
        await assertEventually { self.store.playheads[self.list] == self.cues[2] }
        wc.cueList.handle(.reset)
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]], "held by the typing")
        window.makeFirstResponder(nil)
        await assertEventually { self.wc.cueList.selectedIDs() == [self.cues[2]] }
    }

    /// Adds a list holding one Memo cue with the playhead on `head` (nil: past its end).
    private func addOtherList(playheadOn head: Bool) async throws -> (list: ModelID, cue: ModelID) {
        let other: ModelID = "00000000-0000-0000-0000-0000000000c1"
        let cue: ModelID = "00000000-0000-0000-0000-0000000000c2"
        let memo = try XCTUnwrap(NewCueKind.memo.cueJSON(id: cue, patch: nil))
        guard
            let add = Command.transaction([
                .addCueList(id: other, name: "Other", index: 1), .addCue(memo, list: other, parent: nil, index: 0),
            ]), case .success = await store.send(command: add),
            case .success = await store.transport(.setPlayhead(list: other, cue: head ? cue : nil))
        else {
            XCTFail("other list")
            return (other, cue)
        }
        await sync()
        return (other, cue)
    }

    /// A list with nothing standing by: nothing highlighted, and the inspector must not go on
    /// showing and editing a cue of the list left behind.
    func testSwitchingToAListWithNoPlayheadEmptiesTheInspector() async throws {
        try await threeCues()
        let other = try await addOtherList(playheadOn: false)
        wc.cueList.showList(other.list)
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [])
        XCTAssertNil(wc.inspector.cueForEdit)
        XCTAssertEqual(wc.inspector.emptyLabel.stringValue, loc("inspector.empty"))
        XCTAssertFalse(wc.inspector.emptyLabel.isHidden)
    }

    /// A list switch while a click's `set_playhead` is unanswered: the new list is followed at once.
    func testAListSwitchWithinARoundTripOfAClickFollowsTheNewList() async throws {
        try await threeCues()
        let other = try await addOtherList(playheadOn: true)
        wire.holdResults = true
        click(cues[1])
        wc.cueList.showList(other.list)
        wire.holdResults = false
        wire.releaseResults()
        await assertEventually { self.wc.cueList.selectedIDs() == [other.cue] }
    }

    /// A cue clicked, another list chosen and the first one again, all before the click is answered: each
    /// list comes up with its playhead's cue selected, and Down and GO go on from there. The list used to
    /// come back with nothing selected for good, so Down went to its first cue.
    func testGoingToAnotherListAndBackWithinARoundTripOfAClickSelectsThePlayheadsCue() async throws {
        try await threeCues()
        let main = list
        let other = try await addOtherList(playheadOn: true)
        wire.holdResults = true
        click(cues[1])
        wc.cueList.showList(other.list)
        XCTAssertEqual(wc.cueList.selectedIDs(), [other.cue], "another list's click holds nothing back here")
        // Chosen with the mouse: the press holds the selection until it ends.
        wc.cueList.setFollowHold(.press, true)
        wc.cueList.showList(main)
        wc.cueList.setFollowHold(.press, false)
        await assertEventually("selected before the click is answered") {
            self.wc.cueList.selectedIDs() == [self.cues[1]]
        }
        XCTAssertEqual(wc.inspector.cueForEdit?.id, cues[1])
        wire.holdResults = false
        wire.releaseResults()
        await sync()
        try await assertAllOn(cues[1])
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        try pressKey(try downArrow)
        try await assertAllOn(cues[2])
        try await space()
        await assertEventually("GO fired the cue the display stood by") { running(cues[2]) }
        XCTAssertFalse(running(cues[0]))
    }

    /// A Warnings row's cue is shown in its list while a click in the first list is unanswered: the answer
    /// leaves it selected, so the inspector goes on editing that cue.
    func testACueRevealedInAnotherListStaysSelectedWhenAnEarlierClickIsAnswered() async throws {
        try await threeCues()
        let main = list
        let other = try await addOtherList(playheadOn: false)
        wire.holdResults = true
        click(cues[1])
        wc.reveal(cue: other.cue)
        XCTAssertEqual(wc.cueList.selectedIDs(), [other.cue])
        wire.holdResults = false
        wire.releaseResults()
        await sync()
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [other.cue])
        XCTAssertEqual(wc.inspector.cueForEdit?.id, other.cue)
        XCTAssertEqual(store.playheads[main], cues[1])
    }

    /// Lock playhead to selection off, a list chosen with the mouse: its playhead's cue is selected once the
    /// press ends, and a cue chosen in the list during the press is left alone.
    func testAListChosenWithTheMouseSelectsItsPlayheadsCueWithTheLockOff() async throws {
        try await threeCues()
        let main = list
        let other = try await addOtherList(playheadOn: true)
        guard case .success = await store.send(command: .setSwitch(.lockPlayhead, false)) else {
            return XCTFail("setting")
        }
        await assertEventually("the lock is off") { self.store.isOn(.lockPlayhead) == false }
        wc.cueList.setFollowHold(.press, true)
        wc.cueList.showList(other.list)
        wc.cueList.setFollowHold(.press, false)
        await assertEventually { self.wc.cueList.selectedIDs() == [other.cue] }
        XCTAssertEqual(wc.inspector.cueForEdit?.id, other.cue)
        wc.cueList.setFollowHold(.press, true)
        wc.cueList.showList(main)
        click(cues[2])
        wc.cueList.setFollowHold(.press, false)
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[2]])
        XCTAssertEqual(store.playheads[main], cues[0])
    }

    /// The toolbar adds after what was highlighted when it was used.
    func testToolbarAddAfterThePlayheadMoves() async throws {
        try await threeCues()
        try await chooseFromOpenMenu(afterPlayheadMovesTo: cues[2]) { [self] in wc.cueToolbar.onAdd?(.memo) }
        await assertEventually("the new cue") { self.wc.cueList.roots.count == 4 }
        XCTAssertEqual(wc.cueList.roots[0].id, cues[0])
        XCTAssertEqual(wc.cueList.roots[1].cue.kindType, "memo", "right after cue 1")
    }

    // MARK: A drag whose release never comes

    private func pressKey(_ event: NSEvent) throws {
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
    }

    /// Show Mode comes on under a press in the level matrix: the matrix goes, its mouse-up never comes,
    /// and the highlight must not stay behind, or Down steps from a stale row and GO fires the wrong cue.
    func testShowModeDuringALevelMatrixPressLetsTheHighlightFollow() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("levels")
        let matrix = wc.inspector.audioLevels.matrix
        let master = matrix.rect(of: .master)
        let down = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: matrix.convert(NSPoint(x: master.midX, y: master.midY), to: nil),
                modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber, context: nil, eventNumber: 0,
                clickCount: 1, pressure: 1))
        matrix.mouseDown(with: down)
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        wc.setShowMode(true)
        await assertEventually { self.store.showMode }
        await settle()
        try await assertAllOn(cues[1])
        try pressKey(try downArrow)
        try await assertAllOn(cues[2])
        try await space()
        await assertEventually("GO fired the cue the display stood by") { running(cues[2]) }
        XCTAssertFalse(running(cues[1]))
    }

    /// A release lost any other way: the button is up, and the next key both ends the hold and acts on
    /// the row the playhead is on. No further playhead move is needed.
    func testAGestureWhoseReleaseWasLostEndsOnTheNextKey() async throws {
        try await threeCues()
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        wc.inspector.audioLevels.beginGesture()
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        mouseIsDown = false
        try pressKey(try downArrow)
        try await assertAllOn(cues[2])
    }

    /// A release lost with nothing pressed since: the highlight waits, whatever the engine says, and
    /// nothing wrong can fire, as GO and the arrows are keys and the key ends the gesture first.
    func testALostReleaseWaitsThroughEngineUpdatesAndTheNextKeysActOnTheRightCue() async throws {
        try await threeCues()
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        wc.inspector.audioLevels.beginGesture()
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        mouseIsDown = false
        wc.cueList.handle(.progress([]))
        wc.cueList.handle(.runtime(cues: [], playheads: []))
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]], "the highlight waits")
        try pressKey(try downArrow)
        try await assertAllOn(cues[2])
        try await space()
        await assertEventually("GO ran the cue standing by") { running(cues[2]) }
        XCTAssertFalse(running(cues[0]) || running(cues[1]))
    }

    /// The next press ends the lost gesture everywhere: click cue 2, edit, and it lands on cue 2.
    func testTheNextPressAfterALostReleaseLeavesNothingOfTheGesture() async throws {
        try await threeCues()
        showTab("levels")
        let p = wc.inspector.audioLevels
        p.beginGesture()
        p.fader.doubleValue = -12
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        await assertEventually { self.master(self.cues[0]) == -12 }
        try await pressOnTrackingView {}
        XCTAssertNil(p.gesture, "the panel's gesture is over")
        click(cues[1])
        try await assertAllOn(cues[1])
        XCTAssertEqual(p.levels?.db(.master), master(cues[1]) ?? 0, "the panel shows cue 2")
        wire.forgetSent()
        p.fader.doubleValue = -3
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        await assertEventually("the edit landed on cue 2") { self.master(self.cues[1]) == -3 }
        XCTAssertEqual(master(cues[0]), -12)
        XCTAssertEqual(commands(on: cues[0]), 0)
    }

    /// While the button really is down, neither a key nor an update ends the hold.
    func testAHeldGestureHoldsThroughKeysAndUpdates() async throws {
        try await threeCues()
        let p = wc.inspector.audioLevels
        p.beginGesture()
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        wc.cueList.handle(.progress([]))
        try pressKey(try key("[", code: 33))  // Pause All: a key the monitor takes
        await settle()
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]], "still held")
        p.endGesture()
        try await assertAllOn(cues[1])
    }

    // MARK: A gesture's edits land on the cue it began on, whatever arrives when

    private func matrixEvent(_ type: NSEvent.EventType, dy: CGFloat = 0) throws -> NSEvent {
        let matrix = wc.inspector.audioLevels.matrix
        let master = matrix.rect(of: .master)
        return try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: matrix.convert(NSPoint(x: master.midX, y: master.midY + dy), to: nil),
                modifierFlags: [], timestamp: 0, windowNumber: try XCTUnwrap(wc.window).windowNumber, context: nil,
                eventNumber: 0, clickCount: 1, pressure: 1))
    }

    private func master(_ id: ModelID) -> Double? { kind(id)?["levels"]?["master_db"]?.doubleValue }

    /// A release lost after the fader moved: the panel must show the new cue, and an edit there must
    /// not carry the old cue's master with it.
    func testALostGestureLeavesThePanelOnTheCueNowShown() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("levels")
        let p = wc.inspector.audioLevels
        p.beginGesture()
        p.fader.doubleValue = -12
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        await assertEventually { self.master(self.cues[0]) == -12 }
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        mouseIsDown = false
        _ = app.handleKeyDown(try key("z", code: 6))
        try await assertAllOn(cues[1])
        XCTAssertEqual(p.levels?.db(.master), master(cues[1]) ?? 0, "the panel shows cue 2")
        p.select(.output(0))
        p.beginTyping(p.selection)  // the box opens for typing
        p.levelField.currentEditor()?.selectAll(nil)
        try typeKeys("-20", in: window)
        try typeKeys("\r", in: window, code: 36)
        await assertEventually("the edit landed") {
            self.kind(self.cues[1])?["levels"]?["outputs"]?.arrayValue?.first?["db"]?.doubleValue == -20
        }
        XCTAssertEqual(master(cues[1]), 0, "cue 1's master did not leak to cue 2")
    }

    /// The tail of a drag delivered after its gesture was given up goes nowhere.
    func testADragsTailAfterALostReleaseNeverReachesAnotherCue() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("levels")
        let matrix = wc.inspector.audioLevels.matrix
        matrix.mouseDown(with: try matrixEvent(.leftMouseDown))
        matrix.mouseDragged(with: try matrixEvent(.leftMouseDragged, dy: 40))
        await assertEventually { self.master(self.cues[0]) == -10 }
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        mouseIsDown = false
        _ = app.handleKeyDown(try key("z", code: 6))
        try await assertAllOn(cues[1])
        wire.forgetSent()
        matrix.mouseDragged(with: try matrixEvent(.leftMouseDragged, dy: 60))
        matrix.mouseUp(with: try matrixEvent(.leftMouseUp, dy: 60))
        await sync()
        await settle()
        XCTAssertEqual(commands(on: cues[1]), 0, "nothing went to the cue it never started on")
    }

    private func dragTrim(to seconds: Double) async throws -> WaveformView {
        let wave = wc.inspector.timeLoops.waveform
        await assertEventually { wave.duration != nil }
        wave.frame = NSRect(x: 0, y: 0, width: 600, height: 100)
        wire.forgetSent()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0)))
        wave.drag(toX: wave.scale.x(seconds))
        return wave
    }

    private func assertTrim(of id: ModelID, is seconds: Double, line: UInt = #line) async {
        await assertEventually("the trim landed", line: line) {
            abs((self.kind(id)?["start_time"]?.doubleValue ?? 0) - seconds) < 0.01
        }
    }

    /// A lost release never drops the operator's trim: it lands on its own cue and only there, and the
    /// late mouse-up does nothing.
    func testAWaveformTrimWhoseReleaseWasLostLandsOnItsCue() async throws {
        try await threeCues()
        let wave = try await dragTrim(to: 0.3)
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        mouseIsDown = false
        _ = app.handleKeyDown(try key("z", code: 6))
        await assertTrim(of: cues[0], is: 0.3)
        try await assertAllOn(cues[1])
        wave.drag(toX: wave.scale.x(0.4))
        wave.endDrag()
        await sync()
        await settle()
        await assertTrim(of: cues[0], is: 0.3)
        XCTAssertEqual(kind(cues[1])?["start_time"]?.doubleValue ?? 0, 0)
        XCTAssertEqual(commands(on: cues[1]), 0)
    }

    /// Save and Close commit first: a menu command after a lost release, with no key and no press in
    /// the window, finds the trim saved.
    func testCommittingPendingEditsFinishesADragWhoseReleaseWasLost() async throws {
        try await threeCues()
        _ = try await dragTrim(to: 0.3)
        mouseIsDown = false
        let committed = await wc.commitPendingEdits()
        XCTAssertTrue(committed)
        await assertTrim(of: cues[0], is: 0.3)
    }

    /// The drag's view going away ends the gesture and commits what was dragged.
    func testATabChangeEndsAWaveformDragAndCommitsIt() async throws {
        try await threeCues()
        showTab("timeLoops")
        _ = try await dragTrim(to: 0.3)
        showTab("basics")
        await assertTrim(of: cues[0], is: 0.3)
        XCTAssertNil(wc.inspector.timeLoops.waveform.dragging)
    }

    /// The selection moves to a cue without the tab: the tabs change under the drag.
    func testASelectionThatChangesTheTabsEndsAWaveformDragAndCommitsIt() async throws {
        try await threeCues()
        let made = await wc.editor.add(.group)
        let group = try XCTUnwrap(made)
        await assertEventually { self.wc.cueList.selectedIDs() == [group] }
        click(cues[0])
        await assertEventually { self.wc.inspector.cueForEdit?.id == self.cues[0] }
        let wave = try await dragTrim(to: 0.3)
        wc.cueList.selectAsUser([group])
        XCTAssertNil(wave.dragging)
        await assertTrim(of: cues[0], is: 0.3)
    }

    func testHidingTheInspectorEndsAWaveformDragAndCommitsIt() async throws {
        try await threeCues()
        _ = try await dragTrim(to: 0.3)
        wc.setVisible(.inspector, false)
        await assertTrim(of: cues[0], is: 0.3)
        XCTAssertNil(wc.inspector.timeLoops.waveform.dragging)
    }

    func testClosingTheWindowEndsAWaveformDragAndCommitsIt() async throws {
        try await threeCues()
        _ = try await dragTrim(to: 0.3)
        wc.windowWillClose(Notification(name: NSWindow.willCloseNotification))
        await assertTrim(of: cues[0], is: 0.3)
        XCTAssertNil(wc.inspector.timeLoops.waveform.dragging)
    }

    /// Show Mode is the one exception: it locks the show, so a drag not yet committed is given up.
    func testShowModeGivesUpAWaveformDrag() async throws {
        try await threeCues()
        let wave = try await dragTrim(to: 0.3)
        wc.setShowMode(true)
        await assertEventually { self.store.showMode }
        XCTAssertNil(wave.dragging)
        await settle()
        await sync()
        XCTAssertEqual(commands(on: cues[0]), 0)
    }

    // MARK: A click while the engine's move is on its way

    /// The store still shows the old playhead because the engine's move has not arrived: a click on
    /// that row must still send, or the move lands and GO fires another cue.
    func testAClickDuringAnEngineMoveStillMovesThePlayhead() async throws {
        try await threeCues()
        wire.holdRuntime = true
        let other = Rig(engine: engine, workspace: doc)
        guard await other.connect(),
            case .success = await other.store.transport(.setPlayhead(list: list, cue: cues[1]))
        else { return XCTFail("set_playhead elsewhere") }
        other.client.stop()
        XCTAssertEqual(store.playheads[list], cues[0], "the move has not arrived here")
        wc.cueList.rowClicked(wc.cueList.outlineView.row(forItem: wc.cueList.node(cues[0])))
        await sync()
        wire.holdRuntime = false
        wire.releaseResults()
        try await assertAllOn(cues[0])
        await sync()
        await settle()
        try await assertAllOn(cues[0])
        try await space()
        await assertEventually("GO ran the clicked cue") { running(cues[0]) }
    }

    /// The selection moved under a gesture by anything but the follow (a menu key, another client
    /// deleting a cue): the edits stay bound to the cue the gesture began on.
    func testAFaderDragStaysOnItsCueWhenTheSelectionMovesUnderIt() async throws {
        try await threeCues()
        let p = wc.inspector.audioLevels
        wire.forgetSent()
        p.beginGesture()
        p.fader.doubleValue = -6
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        wc.cueList.selectAsUser([cues[1]])
        p.fader.doubleValue = -12
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        p.endGesture()
        await assertEventually { self.master(self.cues[0]) == -12 }
        await sync()
        XCTAssertEqual(commands(on: cues[1]), 0)
        XCTAssertEqual(p.levels?.db(.master), master(cues[1]) ?? 0, "the panel shows cue 2 after the gesture")
    }

    func testALevelMatrixPressStaysOnItsCueWhenTheSelectionMovesUnderIt() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("levels")
        let matrix = wc.inspector.audioLevels.matrix
        wire.forgetSent()
        matrix.mouseDown(with: try matrixEvent(.leftMouseDown))
        wc.cueList.selectAsUser([cues[1]])
        await settle()
        matrix.mouseDragged(with: try matrixEvent(.leftMouseDragged, dy: 40))
        matrix.mouseUp(with: try matrixEvent(.leftMouseUp, dy: 40))
        await assertEventually { self.master(self.cues[0]) == -10 }
        await sync()
        XCTAssertEqual(commands(on: cues[1]), 0)
    }

    func testAWaveformDragStaysOnItsCueWhenTheSelectionMovesUnderIt() async throws {
        try await threeCues()
        let wave = wc.inspector.timeLoops.waveform
        await assertEventually { wave.duration != nil }
        wave.frame = NSRect(x: 0, y: 0, width: 600, height: 100)
        wire.forgetSent()
        XCTAssertTrue(wave.beginDrag(atX: wave.scale.x(0)))
        wave.drag(toX: wave.scale.x(0.3))
        wc.cueList.selectAsUser([cues[1]])
        wave.endDrag()
        await assertEventually { abs((self.kind(self.cues[0])?["start_time"]?.doubleValue ?? 0) - 0.3) < 0.01 }
        await sync()
        XCTAssertEqual(commands(on: cues[1]), 0)
    }

    // MARK: A refusal outlives the follow it was held behind

    /// Text refused on Return with a follow held: the follow runs at once and the operator must still
    /// see why the text went back. The next follow clears it.
    private func assertRefusalSurvivesTheHeldFollow(
        field: NSTextField, to head: ModelID, next: ModelID
    ) async throws {
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(field))
        field.currentEditor()?.selectAll(nil)
        try typeKeys("abc", in: window)
        try await moveElsewhere(to: head)
        await assertEventually { self.store.playheads[self.list] == head }
        try typeKeys("\r", in: window, code: 36)
        await assertEventually { self.wc.cueList.selectedIDs() == [head] }
        await settle()
        XCTAssertFalse(wc.inspector.messageLabel.stringValue.isEmpty, "the refusal is still on screen")
        try await moveElsewhere(to: next)
        await assertEventually { self.wc.cueList.selectedIDs() == [next] }
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, "", "it does not follow the show for good")
    }

    /// No follow was held behind the typing: a later GO's follow clears the refusal, as it is about
    /// cue 1 and the inspector now shows cue 2.
    func testARefusalWithNoFollowHeldClearsOnTheNextGo() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.preWaitField))
        wc.inspector.preWaitField.currentEditor()?.selectAll(nil)
        try typeKeys("abc", in: window)
        try typeKeys("\r", in: window, code: 36)
        XCTAssertFalse(wc.inspector.messageLabel.stringValue.isEmpty)
        try await space()
        try await assertAllOn(cues[1])
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, "")
    }

    func testAnInvalidReturnWithAHeldFollowKeepsItsMessage() async throws {
        try await threeCues()
        try await assertRefusalSurvivesTheHeldFollow(field: wc.inspector.preWaitField, to: cues[1], next: cues[2])
    }

    func testAnInvalidReturnInATimeAndLoopsFieldKeepsItsMessage() async throws {
        try await threeCues()
        showTab("timeLoops")
        await assertEventually { self.wc.inspector.timeLoops.waveform.duration != nil }
        try await assertRefusalSurvivesTheHeldFollow(
            field: wc.inspector.timeLoops.startField, to: cues[1], next: cues[2])
    }

    func testAnInvalidReturnInAFadeDurationFieldKeepsItsMessage() async throws {
        try await threeCues()
        let made = await wc.editor.add(.fade)
        let fade = try XCTUnwrap(made)
        await assertEventually { self.wc.inspector.cueForEdit?.id == fade }
        showTab("curve")
        try await assertRefusalSurvivesTheHeldFollow(
            field: wc.inspector.fadeSettings.durationField, to: cues[1], next: cues[2])
    }

    // MARK: Return and Esc in the inspector give the keys back

    /// QLab 5.2.2 and 5.2.4 (pp. 36-37): Return in a text field sends focus to the cue list. The held
    /// follow runs, Space fires GO and types nothing.
    func testReturnInAnInspectorFieldEndsTypingAndSpaceFiresGo() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
        try typeKeys("Storm", in: window)
        try await moveElsewhere(to: cues[1])
        await assertHeldOnFirstCue(playheadOn: cues[1])
        try typeKeys("\r", in: window, code: 36)
        await assertEventually("saved") { self.store.model?.cue(self.cues[0])?.name == "Storm" }
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
        try await assertAllOn(cues[1])
        try await space()
        await assertEventually { running(cues[1]) }
        XCTAssertEqual(store.model?.cue(cues[0])?.name, "Storm")
    }

    /// The audio matrix's text fields are the ones QLab's change log names (p. 37).
    func testReturnInALevelFieldEndsTyping() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("levels")
        let field = wc.inspector.audioLevels.levelField
        wc.inspector.audioLevels.beginTyping(wc.inspector.audioLevels.selection)  // the box opens for typing
        field.currentEditor()?.selectAll(nil)
        try typeKeys("-9", in: window)
        try typeKeys("\r", in: window, code: 36)
        await assertEventually("saved") { self.kind(self.cues[0])?["levels"]?["master_db"]?.doubleValue == -9 }
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
    }

    func testReturnInATimeAndLoopsFieldEndsTyping() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("timeLoops")
        await assertEventually { self.wc.inspector.timeLoops.waveform.duration != nil }
        let field = wc.inspector.timeLoops.startField
        XCTAssertTrue(window.makeFirstResponder(field))
        field.currentEditor()?.selectAll(nil)
        try typeKeys("0.2", in: window)
        try typeKeys("\r", in: window, code: 36)
        await assertEventually("saved") { abs((self.kind(self.cues[0])?["start_time"]?.doubleValue ?? 0) - 0.2) < 0.01 }
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
    }

    /// The slice count's field is put away only by the end of editing, which Esc does not report.
    func testEscInTheSliceCountFieldPutsItAwayAndChangesNothing() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("timeLoops")
        let panel = wc.inspector.timeLoops
        await assertEventually { panel.waveform.duration != nil }
        wc.inspector.sendTimeLoops(.addSlice(0.5))
        // The engine's answer, not only the panel's own preview of the edit: that answer redraws it.
        await assertEventually("a slice to count") {
            self.kind(self.cues[0])?["slices"]?.arrayValue?.isEmpty == false && !panel.waveform.sliceMarks.isEmpty
        }
        await sync()
        await settle()
        wire.forgetSent()
        panel.waveform.onEditCount?(0)
        XCTAssertFalse(panel.sliceCountField.isHidden)
        XCTAssertNotNil(panel.sliceCountField.currentEditor())
        try typeKeys("7", in: window)
        try typeKeys("\u{1B}", in: window, code: 53)
        XCTAssertTrue(panel.sliceCountField.isHidden)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
        await settle()
        XCTAssertEqual(commands(on: cues[0]), 0, "the count did not change")
    }

    func testReturnInAFadeDurationFieldEndsTyping() async throws {
        try await threeCues()
        let made = await wc.editor.add(.fade)
        let fade = try XCTUnwrap(made)
        await assertEventually { self.wc.inspector.cueForEdit?.id == fade }
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("curve")
        let field = wc.inspector.fadeSettings.durationField
        XCTAssertTrue(window.makeFirstResponder(field))
        field.currentEditor()?.selectAll(nil)
        try typeKeys("3", in: window)
        try typeKeys("\r", in: window, code: 36)
        await assertEventually("saved") { self.kind(fade)?["duration"]?.doubleValue == 3 }
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
    }

    /// As QLab 5 does (rows 62, 69): Return ends the typing and only Shift-Return types a new line.
    private func assertOnlyShiftReturnTypesALine(in notes: NSTextView) async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("one", in: window)
        try pressKey(try key("\r", code: 36, [.shift]))
        XCTAssertTrue(window.firstResponder === notes, "Shift-Return keeps typing")
        try typeKeys("two", in: window)
        XCTAssertEqual(notes.string, "one\ntwo")
        try pressKey(try key("\r", code: 36, [.option]))
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "Option-Return ends it, as Return does")
        await assertEventually("saved, with no line from Option-Return") {
            self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue == "one\ntwo"
        }
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("!", in: window)
        try typeKeys("\r", in: window, code: 36)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "Return ends it")
        await assertEventually("saved, with no line from Return") {
            !(self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue ?? "").hasSuffix("\n")
                && (self.store.model?.cue(self.cues[0])?.raw["notes"]?.stringValue ?? "").contains("!")
        }
    }

    /// Caps Lock and the keypad's flags are not modifiers here: Shift-Return is still a line, and the
    /// next Space types rather than fires GO. Keypad Enter is a Return.
    private func assertShiftReturnWithOtherFlagsTypesALine(in notes: NSTextView) async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(notes))
        try typeKeys("a", in: window)
        try pressKey(try key("\r", code: 36, [.shift, .capsLock]))
        XCTAssertTrue(window.firstResponder === notes, "Caps Lock")
        try pressKey(try key("\u{3}", code: 76, [.shift, .numericPad]))
        XCTAssertTrue(window.firstResponder === notes, "keypad Enter with Shift")
        try typeKeys(" ", in: window)
        await settle()
        XCTAssertEqual(goes(), 0, "Space typed")
        XCTAssertEqual(notes.string, "a\n\n ")
        try pressKey(try key("\u{3}", code: 76, [.numericPad]))
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "keypad Enter ends the typing")
    }

    func testShiftReturnWithCapsLockOrKeypadTypesALineInTheInspectorNotes() async throws {
        try await assertShiftReturnWithOtherFlagsTypesALine(in: wc.inspector.notesView)
    }

    func testShiftReturnWithCapsLockOrKeypadTypesALineInTheMastheadNotes() async throws {
        try await assertShiftReturnWithOtherFlagsTypesALine(in: wc.masthead.notesView)
    }

    func testOnlyShiftReturnTypesALineInTheInspectorNotes() async throws {
        try await assertOnlyShiftReturnTypesALine(in: wc.inspector.notesView)
    }

    func testOnlyShiftReturnTypesALineInTheMastheadNotes() async throws {
        try await assertOnlyShiftReturnTypesALine(in: wc.masthead.notesView)
    }

    /// Esc drops the text and leaves the keys with the list: Down moves the highlight.
    private func assertEscDropsTheTextAndDownMovesTheHighlight(typingIn view: NSView) async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(view))
        try typeKeys("dropped", in: window)
        try typeKeys("\u{1B}", in: window, code: 53)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
        try pressKey(try downArrow)
        try await assertAllOn(cues[1])
        await sync()
        XCTAssertNotEqual(store.model?.cue(cues[0])?.name, "dropped")
        XCTAssertNotEqual(store.model?.cue(cues[0])?.raw["notes"]?.stringValue, "dropped")
    }

    func testEscInAnInspectorFieldDropsTheTextAndDownMovesTheHighlight() async throws {
        try await assertEscDropsTheTextAndDownMovesTheHighlight(typingIn: wc.inspector.nameField)
    }

    func testEscInTheInspectorNotesDropsTheTextAndDownMovesTheHighlight() async throws {
        try await assertEscDropsTheTextAndDownMovesTheHighlight(typingIn: wc.inspector.notesView)
    }

    func testEscInALevelFieldDropsTheTextAndDownMovesTheHighlight() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        showTab("levels")
        let field = wc.inspector.audioLevels.levelField
        wc.inspector.audioLevels.beginTyping(wc.inspector.audioLevels.selection)  // the box opens for typing
        field.currentEditor()?.selectAll(nil)
        try typeKeys("-9", in: window)
        try typeKeys("\u{1B}", in: window, code: 53)
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView)
        XCTAssertEqual(field.stringValue, LevelText.format(0), "the level it had")
        await settle()
        try await play(0)
        XCTAssertEqual(kind(cues[0])?["levels"]?["master_db"]?.doubleValue, 0)
        try pressKey(try downArrow)
        try await assertAllOn(cues[1])
    }

    // MARK: #496: GO on a group after a mode change

    private var group: ModelID = "none"
    private var child1: ModelID = "none"
    private var child2: ModelID = "none"
    private var cue2: ModelID = "none"

    /// The issue's workspace, made as the operator makes it: a new Group cue; two Audio cues dropped
    /// into it; Audio cue 2 dropped after it; the group's row clicked; `modes` chosen in the Mode
    /// tab, in order.
    private func groupWorkspace(_ modes: [String]) async throws {
        let files = try tempFiles(["one.wav", "two.wav", "three.wav"])
        let made = await wc.editor.add(.group)
        group = try XCTUnwrap(made)
        let kids = await wc.editor.addFiles(Array(files[0..<2]), parent: group, index: 0)
        XCTAssertEqual(kids.count, 2)
        (child1, child2) = (kids[0], kids[1])
        let after = await wc.editor.addFiles([files[2]], parent: nil, index: 1)
        cue2 = try XCTUnwrap(after.first)
        try await play(0)  // the files are probed
        await playheadSettled(on: cue2)
        await assertEventually { wc.cueList.roots.map(\.id) == [group, cue2] }
        await assertEventually { wc.cueList.node(group)?.children.map(\.id) == [child1, child2] }
        click(group)
        try await assertAllOn(group)
        for m in modes { try await choose(m) }
        try await assertAllOn(group)
    }

    /// Reproduce: the issue's steps where the group is the last cue and has been played once (as
    /// the first try of a new group is). The playhead went past the end of the list while the
    /// group's row stayed highlighted and in the inspector, so the operator changed the mode there,
    /// pressed Space and nothing played. Now the highlight and the inspector leave the group with
    /// the playhead, nothing shows as standing by, and the click that brings the group back puts
    /// the playhead on it: Space then plays it in its new mode.
    func testReproduceGoOnAGroupAfterAModeChange() async throws {
        let files = try tempFiles(["one.wav", "two.wav"])
        let made = await wc.editor.add(.group)
        group = try XCTUnwrap(made)
        let kids = await wc.editor.addFiles(files, parent: group, index: 0)
        (child1, child2) = (kids[0], kids[1])
        try await play(0)
        await playheadSettled(on: child2)
        click(group)
        try await assertAllOn(group)
        try await space()
        await assertEventually { running(child1) && running(child2) }
        try await assertAllOn(nil)
        XCTAssertEqual(wc.inspector.emptyLabel.stringValue, loc("inspector.empty"), "the inspector shows no cue")
        try await play(2)
        await assertEventually { !self.running(self.child1) && !self.running(self.child2) }
        click(group)
        try await assertAllOn(group)
        try await choose("playlist")
        try await space()
        await assertEventually("the group plays in its new mode") { running(group) && running(child1) }
        XCTAssertFalse(running(child2))
        try await assertAllOn(nil)
    }

    /// Timeline (QLab 5 manual p. 138): both children and the group run, cue 2 stands by.
    func testTimelineSpaceRunsBothChildrenAndStandsByCue2() async throws {
        try await groupWorkspace([])
        XCTAssertEqual(mode(group), "timeline", "a new group")
        try await space()
        await assertEventually { [group, child1, child2].allSatisfy { running($0) } }
        XCTAssertFalse(running(cue2))
        try await assertAllOn(cue2)
    }

    /// A cue of a Timeline group set to follow, with the inspector's pop-up: its row and the group's are marked
    /// broken, the tooltip and Warnings say why, and Space plays both with nothing refused. Set back, the marks go.
    func testAFollowInATimelineGroupIsMarkedAndTheGroupPlays() async throws {
        try await groupWorkspace([])
        func choose(continue mode: String) async throws {
            click(child1)
            await assertEventually("shown") {
                self.wc.inspector.nameField.isEnabled && self.wc.cueList.selectedIDs() == [self.child1]
            }
            let popup = wc.inspector.continuePopup
            popup.selectItem(at: try XCTUnwrap(InspectorViewController.continueModes.firstIndex(of: mode)))
            XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
        }
        func broken(_ id: ModelID) -> Bool { status(id, 1) == loc("cue.state.broken") }
        func why() -> [String] { WarningRows.make(store: store).map(\.detail) }
        let words = loc("problem.continue_in_timeline")
        XCTAssertFalse(broken(child1) || broken(group))

        try await choose(continue: "auto_follow")
        await assertEventually("both are marked") { broken(child1) && broken(group) }
        XCTAssertFalse(broken(child2))
        let col = wc.cueList.outlineView.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        let row = wc.cueList.outlineView.row(forItem: wc.cueList.node(child1))
        let cell = wc.cueList.outlineView.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell
        XCTAssertTrue(try XCTUnwrap(cell?.images[1].toolTip).contains(words), "the tooltip says why")
        XCTAssertTrue(why().contains { $0.contains(words) }, "Warnings says why")
        XCTAssertNil(
            AppController.cannotStart(group, in: store, disarmed: "openCue.disarmed", broken: "openCue.broken"))

        click(group)
        try await assertAllOn(group)
        try await space()
        await assertEventually("they play") { [group, child1, child2].allSatisfy { running($0) } }
        XCTAssertTrue(store.runtimeWarnings.isEmpty, "nothing was refused")

        try await choose(continue: "do_not_continue")
        await assertEventually("no reason is left") { !why().contains { $0.contains(words) } }
        try await play(2)
        await assertEventually("no mark is left") { status(child1, 1) == nil && status(group, 1) == nil }
    }

    /// Playlist (p. 138): 1.1 runs, then 1.2 once it ends; cue 2 stands by.
    func testPlaylistSpaceRunsTheChildrenOneAfterTheOtherAndStandsByCue2() async throws {
        try await groupWorkspace(["playlist"])
        try await space()
        await assertEventually { running(group) && running(child1) }
        XCTAssertFalse(running(child2))
        try await assertAllOn(cue2)
        try await play(1)
        await assertEventually { self.running(self.child2) && !self.running(self.child1) }
        XCTAssertFalse(running(cue2))
        try await assertAllOn(cue2)
    }

    /// Start first child and enter (pp. 138-139): 1.1 runs, 1.2 stands by; a second Space runs 1.2
    /// and cue 2 stands by.
    func testStartFirstChildAndEnterSpaceRuns1Then12AndStandsByCue2() async throws {
        try await groupWorkspace(["start_first_and_enter"])
        try await space()
        await assertEventually { running(child1) }
        XCTAssertFalse(running(child2))
        try await assertAllOn(child2)
        try await space()
        await assertEventually { running(child2) }
        try await assertAllOn(cue2)
    }

    /// Start first child and go to the next cue (p. 139): 1.1 runs, 1.2 never starts, cue 2 stands by.
    func testStartFirstChildAndGoToNextSpaceRunsOnly11AndStandsByCue2() async throws {
        try await groupWorkspace(["start_first_and_go_to_next"])
        try await space()
        await assertEventually { running(child1) }
        try await assertAllOn(cue2)
        try await play(0.5)
        XCTAssertFalse(running(child2), "1.2 does not start")
        try await play(1)
        XCTAssertFalse(running(child2), "not after 1.1 either")
    }

    /// Start a random child (p. 139): one child runs and cue 2 stands by; once it has stopped, a click
    /// on the group's row and Space run the other (round robin).
    func testStartRandomChildSpaceRunsOneThenTheOtherAfterAClickOnTheGroup() async throws {
        try await groupWorkspace(["start_random"])
        try await space()
        let first = [child1, child2].filter(running)
        XCTAssertEqual(first.count, 1, "exactly one child")
        try await assertAllOn(cue2)
        try await play(2)
        await assertEventually { !self.running(self.child1) && !self.running(self.child2) }
        click(group)
        try await assertAllOn(group)
        try await space()
        let second = [child1, child2].filter(running)
        XCTAssertEqual(second.count, 1)
        XCTAssertNotEqual(first, second, "round robin")
        try await assertAllOn(cue2)
    }

    /// Mode change round trip: Timeline, Playlist, back to Timeline; the last mode chosen is used.
    func testModeChangeRoundTripRunsBothChildren() async throws {
        try await groupWorkspace(["playlist", "timeline"])
        try await space()
        await assertEventually { running(child1) && running(child2) }
        try await assertAllOn(cue2)
    }
}

// MARK: Cues aimed at a cue list or cart (issue #1010), each test by the flows it covers

/// Main holds the acting cues and a Wait after them; the list Effects (number E) holds the Waits Rain, Thunder and
/// Wind and is open in the sidebar's tree, whose marks say what plays there while Main stays on screen.
extension PlayheadFlowTests {
    private static let effects: ModelID = "00001010-0000-4000-8000-0000000000e1"
    private static let rain: ModelID = "00001010-0000-4000-8000-000000000011"
    private static let thunder: ModelID = "00001010-0000-4000-8000-000000000012"
    private static let wind: ModelID = "00001010-0000-4000-8000-000000000013"
    private static let after: ModelID = "00001010-0000-4000-8000-000000000020"
    private static func act(_ n: Int) -> ModelID { ModelID("00001010-0000-4000-8000-00000000000\(n)") }

    private func order(_ commands: Command..., line: UInt = #line) async {
        for command in commands {
            if case .failure(let error) = await store.send(command: command) {
                XCTFail("\(command): \(error)", line: line)
            }
        }
    }

    private func put(
        _ kind: NewCueKind, _ name: String, as id: ModelID, in list: ModelID, at index: Int, target: ModelID? = nil,
        tile: Int64? = nil, parent: ModelID? = nil
    ) async throws {
        var cue = try XCTUnwrap(kind.cueJSON(id: id, patch: nil, target: target))
        cue.set("name", .string(name))
        if let tile {
            cue.set("cart_position", .object(["row": .int((tile - 1) / 15 + 1), "column": .int((tile - 1) % 15 + 1)]))
        }
        await order(.addCue(cue, list: list, parent: parent, index: index))
        if kind == .wait { await order(.setProperty(id, .duration(60))) }
    }

    /// The show, `acts` aimed at Effects, with Main's first cue clicked.
    private func showWithEffects(_ acts: [(kind: NewCueKind, name: String)]) async throws {
        wc.cueList.isLeftButtonDown = { false }
        let main = list
        await order(
            .addCueList(id: Self.effects, name: "Effects", index: 1),
            .setCueListNumber(id: Self.effects, number: "E"))
        for (index, cue) in [(Self.rain, "Rain"), (Self.thunder, "Thunder"), (Self.wind, "Wind")].enumerated() {
            try await put(.wait, cue.1, as: cue.0, in: Self.effects, at: index)
        }
        for (index, act) in acts.enumerated() {
            try await put(act.kind, act.name, as: Self.act(index), in: main, at: index, target: Self.effects)
        }
        try await put(.wait, "After", as: Self.after, in: main, at: acts.count)
        await assertEventually("the cues are listed") { self.wc.cueList.roots.count == acts.count + 1 }
        await assertEventually { self.store.model?.cue(Self.wind) != nil }
        await assertEventually { self.store.engineHeads[Self.effects] == Self.rain }
        wc.sidebar.setOpen(true, list: Self.effects)
        try await standBy(Self.act(0))
    }

    /// A click on a row of Main, which then stands by.
    private func standBy(_ id: ModelID) async throws {
        click(id)
        await assertEventually { self.store.engineHeads[self.list] == id && self.store.playheads[self.list] == id }
        await sync()
    }

    /// The state mark on the row of a cue of Effects in the sidebar's tree; nil for none.
    private func treeMark(_ id: ModelID) -> String? {
        let side = wc.sidebar
        let row = side.listRows.firstIndex {
            if case .cue(_, let cue, _) = $0 { return cue == id } else { return false }
        }
        guard let row,
            let cell = side.listTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? CueListNameCell,
            !cell.stateMark.isHidden
        else { return nil }
        return cell.stateMark.accessibilityLabel()
    }

    private func assertMarks(_ wanted: [(id: ModelID, key: String?)], line: UInt = #line) async {
        for (id, key) in wanted {
            await assertEventually("\(id): \(key ?? "no mark")", line: line) {
                self.treeMark(id) == key.map { loc($0) }
            }
        }
    }

    private func targetWords(_ id: ModelID) -> String? {
        let outline = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let column = outline.column(withIdentifier: NSUserInterfaceItemIdentifier("target"))
        let cell = outline.view(atColumn: column, row: outline.row(forItem: node), makeIfNecessary: true)
        return (cell as? CueCell)?.label.stringValue
    }

    /// S1, S2, P7: a Start is a GO on the list while Main stays on screen and GO on Main; a GoTo takes GO to the
    /// list, which the GO area then names with its cue, and the next GO fires that.
    func testS1S2P7AStartIsAGoOnTheListAndAGoToTakesGoThere() async throws {
        try await showWithEffects([(.start, "Storm"), (.start, "More"), (.goto, "Over")])
        let main = list
        try await space()
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, nil)])
        XCTAssertEqual(list, main, "Main stays on screen")
        XCTAssertNil(wc.masthead.goList, "and GO on it")
        await assertEventually { self.wc.masthead.standbyField.stringValue.contains("More") }
        try await space()
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, "cue.state.running"), (Self.wind, nil)])
        try await space()
        await assertEventually("GO is on Effects") { self.wc.masthead.goList == "Effects" }
        XCTAssertEqual(list, main)
        await assertMarks([(Self.wind, nil)])
        XCTAssertTrue(wc.masthead.standbyField.stringValue.contains("Wind"), wc.masthead.standbyField.stringValue)
        XCTAssertEqual(wc.sidebar.goElsewhere, Self.effects, "its row has the pointer")
        try await space()
        await assertMarks([(Self.wind, "cue.state.running")])
        XCTAssertFalse(running(Self.after))
    }

    /// S10: a Start aimed at a cart loads its tiles and starts none.
    func testS10AStartAimedAtACartLoadsItsTiles() async throws {
        try await showWithEffects([(.start, "Ready")])
        let spots: ModelID = "00001010-0000-4000-8000-0000000000e2"
        let tiles: [ModelID] = [
            "00001010-0000-4000-8000-000000000041", "00001010-0000-4000-8000-000000000042",
        ]
        await order(.addCart(id: spots, name: "Spots", index: 2, grid: CartGrid(rows: 4, columns: 4)))
        for (index, tile) in tiles.enumerated() {
            try await put(.wait, "Tile", as: tile, in: spots, at: index, tile: Int64(index + 1))
        }
        await order(.setProperty(Self.act(0), .target(spots)))
        await assertEventually { self.targetWords(Self.act(0)) == "Spots" }
        try await space()
        wc.cueList.showList(spots)
        for tile in tiles {
            await assertEventually("the tile says it is loaded") {
                guard let node = self.wc.cueList.node(tile) else { return false }
                return self.wc.cueList.spokenRow(node, asTile: true).contains(loc("spoken.state.loaded"))
            }
        }
    }

    /// T9, T10: the list is put above Main and then deleted while its cue plays. Moved, it plays on and the cues aimed
    /// at it read as before; gone, its cue stops and they are broken, in Warnings too, until Undo.
    func testT9T10TheListMovedAndThenDeletedWhileItPlays() async throws {
        try await showWithEffects([(.start, "Storm"), (.fade, "Down")])
        let (main, storm, down) = (list, Self.act(0), Self.act(1))
        await setFade(down, master: -20, outputs: [])
        func warned(_ cue: ModelID) -> Bool { WarningRows.make(store: store).contains { $0.cue == cue && $0.broken } }
        await assertEventually { !warned(storm) && !warned(down) }
        try await space()
        await assertMarks([(Self.rain, "cue.state.running")])
        await order(.moveCueList(id: Self.effects, index: 0))
        await assertEventually { self.store.model?.cueLists.first?.id == Self.effects }
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, nil)])
        XCTAssertEqual(list, main)
        XCTAssertEqual(targetWords(storm), "E")
        XCTAssertEqual(store.engineHeads[Self.effects], Self.thunder)
        XCTAssertEqual(store.engineHeads[main], down)

        await wc.sidebar.delete(list: Self.effects)
        for cue in [storm, down] {
            await assertEventually { self.targetWords(cue) == "?" && self.status(cue, 1) == loc("cue.state.broken") }
            await assertEventually("in Warnings") { warned(cue) }
        }
        await assertEventually("Rain stopped") { self.store.cueStates[Self.rain]?.state.isActive != true }
        await wc.editor.undo()
        for cue in [storm, down] {
            await assertEventually { self.targetWords(cue) == "E" && self.status(cue, 1) == nil }
            await assertEventually { !warned(cue) }
        }
    }

    /// P1, P3, P4: Pause aimed at the list marks what plays there as paused, Resume All as playing again, and Stop
    /// takes the marks away, while the cue after the Stop starts.
    func testP1P3P4TheMarksOfCuesPausedAndStoppedThroughTheirList() async throws {
        try await showWithEffects([(.start, "Storm"), (.pause, "Hold"), (.stop, "Quiet")])
        await order(.setProperty(Self.act(2), .continueMode("auto_continue")))
        try await space()
        await assertMarks([(Self.rain, "cue.state.running")])
        try await space()
        await assertMarks([(Self.rain, "cue.state.paused"), (Self.thunder, nil)])
        XCTAssertNil(app.handleKeyDown(try key("]", code: 30)), "Resume All")
        await assertMarks([(Self.rain, "cue.state.running")])
        try await space()
        await assertMarks([(Self.rain, nil), (Self.thunder, nil)])
        await assertEventually("the Stop's continue") { self.running(Self.after) }
        XCTAssertEqual(store.engineHeads[Self.effects], Self.thunder, "no playhead moved")
    }

    /// P8: Disarm clears the Armed box of the list shown in the inspector and a Start then does nothing; Arm ticks it.
    func testP8TheListsArmedBoxFollowsDisarmAndArm() async throws {
        try await showWithEffects([(.disarm, "Safe"), (.start, "Storm"), (.arm, "Live")])
        let main = list
        func armedBox() -> NSControl.StateValue {
            wc.sidebar.onChooseList?(Self.effects)
            return wc.inspector.cueListView.armedCheck.state
        }
        try await space()
        await assertEventually { armedBox() == .off }
        wc.sidebar.onChooseList?(main)
        try await standBy(Self.act(1))
        try await space()
        await assertMarks([(Self.rain, nil)])
        XCTAssertEqual(store.engineHeads[Self.effects], Self.rain)
        try await space()
        await assertEventually { armedBox() == .on }
    }

    /// D3: a Fade aimed at the list leaves what it fades marked as playing until it ends and stops it; the
    /// cue after it starts then.
    func testD3AFadeThatStopsTheListAndItsFollow() async throws {
        try await showWithEffects([(.start, "Storm"), (.fade, "Down")])
        let down = Self.act(1)
        await setFade(down, master: -60, outputs: [])
        await order(
            .setProperty(down, .duration(1)), .setProperty(down, .continueMode("auto_follow")),
            .setProperty(down, .kindFields(["stop_target_when_done": .bool(true)])))
        try await space()
        try await space()
        await assertEventually { self.running(down) }
        await assertMarks([(Self.rain, "cue.state.running")])
        XCTAssertFalse(running(Self.after))
        try await play(1.2)
        await assertMarks([(Self.rain, nil)])
        await assertEventually("the follow") { self.running(Self.after) && !self.running(down) }
        XCTAssertEqual(store.engineHeads[Self.effects], Self.thunder)
    }

    /// S13: an audition GO on a Start aimed at the list marks its cue as auditioning in the tree, and Main stays
    /// on screen; what plays there in the show keeps its mark.
    func testS13AnAuditionedStartMarksTheListsCueAsAuditioning() async throws {
        try await showWithEffects([(.start, "Storm"), (.start, "Heard")])
        let main = list
        try await space()
        await assertMarks([(Self.rain, "cue.state.running")])
        let before = goes()
        XCTAssertNil(app.handleKeyDown(try key(" ", code: 49, [.option])), "Audition GO")
        await assertEventually { self.goes() == before + 1 }
        await sync()
        try await play(0.1)
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, "cue.auditioning")])
        XCTAssertEqual(list, main)
    }

    /// P6: a Load of five seconds aimed at the list marks the cue standing by there as loaded, and no other; with
    /// the list on screen its Duration cell reads the point it is loaded to.
    func testP6TheListsCueReadsTheTimeItIsLoadedTo() async throws {
        try await showWithEffects([(.load, "Ready")])
        await order(.setProperty(Self.act(0), .loadToTime(5)))
        try await space()
        await assertMarks([(Self.rain, "cue.state.loaded"), (Self.thunder, nil)])
        XCTAssertEqual(store.engineHeads[Self.effects], Self.rain)
        wc.cueList.showList(Self.effects)
        await assertEventually("it stands at five seconds") {
            guard let node = self.wc.cueList.node(Self.rain) else { return false }
            return self.wc.cueList.durationText(node) == CueTime.running(5)
        }
        XCTAssertEqual(status(Self.rain, 1), loc("cue.state.loaded"))
    }

    /// D6: Revert with two Fades selected is asked for each of them, with a cue of another kind selected beside a
    /// Fade for the Fade alone, and the engine takes every one.
    func testD6RevertIsAskedForEachFadeSelected() async throws {
        try await showWithEffects([(.start, "Storm"), (.fade, "Down"), (.fade, "Lower")])
        let (down, lower) = (Self.act(1), Self.act(2))
        for fade in [down, lower] { await setFade(fade, master: -20, outputs: []) }
        for _ in 0..<3 { try await space() }
        try await play(0.5)
        for (selected, wanted) in [([down, lower], [1, 1]), ([Self.act(0), lower], [1, 2])] {
            wc.cueList.select(selected)
            listDelegate.revertFade(nil)
            await assertEventually { self.revertsSent(down) == wanted[0] && self.revertsSent(lower) == wanted[1] }
            await sync()
        }
        XCTAssertFalse(store.logEntries.contains { $0.level == .error }, "none is refused")
        await assertMarks([(Self.rain, "cue.state.running")])
    }

    /// X1: in Show Mode GO on a Start aimed at the list runs as in Edit Mode and Main stays on screen.
    func testX1InShowModeGoOnAStartStillStartsTheListsCue() async throws {
        try await showWithEffects([(.start, "Storm")])
        let main = list
        wc.setShowMode(true)
        await assertEventually { self.store.showMode }
        try await space()
        await assertMarks([(Self.rain, "cue.state.running")])
        XCTAssertEqual(list, main)
    }

    private static let music: ModelID = "00001010-0000-4000-8000-000000000031"
    private static let last: ModelID = "00001010-0000-4000-8000-000000000032"
    private static let spots: ModelID = "00001010-0000-4000-8000-0000000000e2"

    /// Turns Waits into sounds: a minute's tone each, at `db`.
    private func makeSound(_ ids: ModelID..., db: Double = 0) async throws {
        let file = engine.folder.appendingPathComponent("tone.wav")
        if !FileManager.default.fileExists(atPath: file.path) { try writeWAV(file, seconds: 60) }
        let fresh = try XCTUnwrap(NewCueKind.audio.cueJSON(id: "x", patch: store.model?.patches.first)?["kind"])
        var levels = try XCTUnwrap(LevelSet(kind: fresh))
        levels.master = db
        for id in ids {
            await order(.setProperty(id, .kind(levels.json(into: fresh))), .setProperty(id, .media(file.path)))
        }
        await assertEventually("the sound is read") { ids.allSatisfy { (self.store.problems[$0] ?? []).isEmpty } }
        try await play(0)
    }

    /// A Fade of the sound of its target by `db`, over `seconds`.
    private func makeFade(_ id: ModelID, db: Double, seconds: Double = 2, stops: Bool = false) async {
        await setFade(id, master: db, outputs: [])
        await order(
            .setProperty(id, .duration(seconds)),
            .setProperty(id, .kindFields(["stop_target_when_done": .bool(stops)])))
    }

    /// A click on the row of a list in the sidebar.
    private func show(_ id: ModelID) async {
        let side = wc.sidebar
        let row = side.listRows.firstIndex {
            if case .list(let i) = $0 { return side.lists[i].id == id } else { return false }
        }
        side.listTable.selectRowIndexes(row.map { [$0] } ?? [], byExtendingSelection: false)
        await assertEventually { self.list == id }
        await sync()
    }

    /// GO on a cue of the list shown, clicked first.
    private func fire(_ id: ModelID) async throws {
        try await standBy(id)
        try await space()
    }

    /// Pause (Resume on a paused cue) or Panic on the cue's row in Active Cues.
    private func pressActive(_ id: ModelID, _ button: KeyPath<ActiveCueCell, ActiveCueButton>) async throws {
        await assertEventually("in Active Cues") { self.wc.sidebar.activeCues.contains(id) }
        let row = try XCTUnwrap(wc.sidebar.activeCues.firstIndex(of: id))
        let cell = wc.sidebar.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true)
        try XCTUnwrap(cell as? ActiveCueCell)[keyPath: button].performClick(nil)
        await sync()
        try await play(0.1)
    }

    /// Presses the start button of a tile of the cart shown.
    private func pressTile(_ column: Int) async throws {
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let tile = try XCTUnwrap(wc.cueList.cartGrid.tile(at: CartPosition(row: 1, column: column)))
        XCTAssertTrue(tile.startButton.accessibilityPerformPress())
        await sync()
        try await play(0.1)
    }

    private func pressKey(_ chars: String, code: UInt16) async throws {
        XCTAssertNil(app.handleKeyDown(try key(chars, code: code)), "\(chars) is taken")
        await sync()
        try await play(0.1)
    }

    /// The states the rows of the list shown read; nil for idle.
    private func assertRows(_ wanted: [(id: ModelID, key: String?)], line: UInt = #line) async {
        for (id, key) in wanted {
            await assertEventually("\(id): \(key ?? "idle")", line: line) { self.status(id, 1) == key.map { loc($0) } }
        }
    }

    /// How loud a cue is on its first output over three tenths of a second, by its meter; 0 while it is silent.
    private func loud(_ id: ModelID) async throws -> Double {
        _ = try await heardOnDevice()
        return Double(wire.cuePeaks[id]?.first ?? 0)
    }

    /// Each cue sounds `db` from the file's own level.
    private func assertSounds(_ wanted: [(id: ModelID, db: Double)], line: UInt = #line) async throws {
        _ = try await heardOnDevice()
        for (id, db) in wanted {
            let level = 3000.0 / 32768 * pow(10, db / 20)
            XCTAssertEqual(
                Double(wire.cuePeaks[id]?.first ?? 0), level, accuracy: level * 0.08, "\(id) at \(db) dB", line: line)
        }
    }

    /// The rows of the Logs page that hold `words`.
    private func logged(_ words: String) async -> Int {
        let status = wc.statusWindow
        await status.present(.logs).value
        defer { status.window?.close() }
        return status.logs.visible.filter { $0.message.contains(words) }.count
    }

    private func assertLogged(_ words: String, _ count: Int, line: UInt = #line) async {
        await sync()
        let found = await logged(words)
        XCTAssertEqual(found, count, words, line: line)
    }

    private func isWarned(_ cue: ModelID) -> Bool { WarningRows.make(store: store).contains { $0.cue == cue } }

    /// S3, S4, S12: a Start follows a sequence in the list; a cue paused there stays paused; past the last
    /// cue a Start plays nothing, its continue still runs, the log says why, and nothing is broken.
    func testS3S4S12ASequenceAPausedCueAndNothingStandingBy() async throws {
        try await showWithEffects([(.start, "Storm"), (.start, "More"), (.start, "Again")])
        await order(
            .setProperty(Self.rain, .continueMode("auto_continue")),
            .setProperty(Self.act(2), .continueMode("auto_continue")))
        try await makeSound(Self.rain, Self.thunder)
        try await space()
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, "cue.state.running"), (Self.wind, nil)])
        try await assertSounds([(Self.rain, 0), (Self.thunder, 0)])
        XCTAssertEqual(store.engineHeads[Self.effects], Self.wind, "past the sequence")
        try await pressActive(Self.rain, \.pauseButton)
        try await space()
        await assertMarks([(Self.rain, "cue.state.paused"), (Self.wind, "cue.state.running")])
        await assertEventually("past the end") { self.store.engineHeads[Self.effects] == nil }
        try await space()
        await assertEventually("the Start's continue") { self.running(Self.after) }
        await assertMarks([(Self.rain, "cue.state.paused")])
        await assertLogged("nothing stands by in cue list \"Effects\"", 1)
        await assertRows([(Self.act(2), nil)])
        XCTAssertFalse(isWarned(Self.act(2)))
    }

    /// S5: double-GO protection guards the hand on GO: two Starts on one GO both act, and one fired by its
    /// hotkey does not hold up a GO by hand right after it.
    func testS5TwoStartsOnOneGoAndAGoByHandRightAfterAStart() async throws {
        try await showWithEffects([(.start, "Storm"), (.start, "More"), (.start, "By key")])
        try await put(.wait, "Hail", as: Self.last, in: Self.effects, at: 3)
        await order(
            .setProperty(Self.act(0), .continueMode("auto_continue")),
            .setProperty(Self.act(2), .triggers(hotkey: KeyChord("j").hotkeyJSON, enabled: true)),
            .setWorkspaceNumber("min_go_interval", 1))
        await assertEventually { self.store.model?.settings["min_go_interval"]?.doubleValue == 1 }
        try await space()
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, "cue.state.running"), (Self.wind, nil)])
        try await play(1.5)
        await show(Self.effects)
        XCTAssertNil(app.handleKeyDown(try key("j", code: 38)))
        try await space()
        await assertMarks([(Self.wind, "cue.state.running"), (Self.last, "cue.state.running")])
    }

    /// S6: a second trigger of the list that stops acts in place of the second GO; a disarmed list does not
    /// start and the log says so.
    func testS6TheListsSecondTriggerAndArmedState() async throws {
        try await showWithEffects([(.start, "Storm"), (.start, "More"), (.start, "Off")])
        await order(.setCueListProperty(Self.effects, .secondTrigger("stop")))
        try await space()
        await assertMarks([(Self.rain, "cue.state.running")])
        try await space()
        await assertMarks([(Self.rain, nil), (Self.thunder, nil)])
        await order(.setCueListProperty(Self.effects, .armed(false)))
        try await space()
        await assertMarks([(Self.rain, nil), (Self.thunder, nil)])
        XCTAssertEqual(store.engineHeads[Self.effects], Self.thunder)
        await assertLogged("is disarmed; it does not start", 1)
    }

    /// S7: a Start aimed at its own list starts the cue after it, at once or when its pre-wait is over.
    func testS7AStartAimedAtItsOwnList() async throws {
        try await showWithEffects([(.start, "Own"), (.start, "Late")])
        try await put(.wait, "Last", as: Self.last, in: list, at: 3)
        for act in [Self.act(0), Self.act(1)] { await order(.setProperty(act, .target(list))) }
        await order(.setProperty(Self.act(1), .preWait(1)))
        try await space()
        await assertRows([(Self.act(1), "cue.state.preWaiting"), (Self.after, nil)])
        XCTAssertEqual(store.engineHeads[list], Self.after)
        try await play(1)
        await assertRows([(Self.after, "cue.state.running"), (Self.last, nil)])
        XCTAssertEqual(store.engineHeads[list], Self.last)
    }

    /// S8, S9: two lists that start each other: with no waits the rounds are cut and the log says so, with
    /// waits they go on. Either way the app answers, a sound of a third list has no gap, Panic ends it all, and
    /// a GO works after Reset All.
    func testS8S9TwoListsThatStartEachOther() async throws {
        try await showWithEffects([(.goto, "Back"), (.start, "Over")])
        let (main, third) = (list, Self.spots)
        await order(.addCueList(id: third, name: "Third", index: 2))
        try await put(.wait, "Bed", as: Self.music, in: third, at: 0)
        try await makeSound(Self.music)
        func act(_ id: ModelID, _ kind: NewCueKind, _ target: ModelID) async throws {
            let aimed = try XCTUnwrap(kind.cueJSON(id: id, patch: nil, target: target)?["kind"])
            await order(.setProperty(id, .kind(aimed)))
        }
        try await act(Self.act(0), .goto, Self.rain)
        try await act(Self.rain, .goto, Self.act(0))
        try await act(Self.thunder, .start, main)
        for id in [Self.act(0), Self.rain] { await order(.setProperty(id, .continueMode("auto_continue"))) }
        for wait in [0.0, 0.5] {
            for id in [Self.act(1), Self.thunder] { await order(.setProperty(id, .preWait(wait))) }
            await show(third)
            try await fire(Self.music)
            await show(main)
            try await fire(Self.act(0))
            func laps() async -> Int { await logged("GO on cue list \"Effects\"") }
            let before = await laps()
            for _ in 0..<10 {
                wire.resetDevicePeaks()
                try await play(0.3)
                XCTAssertGreaterThan(wire.cuePeaks[Self.music]?.first ?? 0, 0.08, "no gap")
            }
            if wait == 0 {
                let cut = await logged("Check whether cues start each other")
                XCTAssertGreaterThan(cut, 0)
            } else {
                let gone = await laps() - before
                XCTAssertTrue((2...4).contains(gone), "a lap a second: \(gone)")
            }
            _ = app.handleKeyDown(try key("\u{1B}", code: 53))
            await sync()
            try await play(12)
            let ended = await laps()
            try await play(2)
            let later = await laps()
            XCTAssertEqual(later, ended, "nothing starts after the panic")
            await assertEventually("nothing plays") { !self.store.cueStates.values.contains { $0.state.isActive } }
            _ = await app.perform(.resetAll).value
            try await fire(Self.after)
            await assertRows([(Self.after, "cue.state.running")])
            _ = await app.perform(.stopAll).value
            await assertRows([(Self.after, nil)])
        }
    }

    /// S10: with more tiles than can be loaded, a Start aimed at the cart loads as many as it may, starts none,
    /// leaves the one that plays playing, and the log says how many are left.
    func testS10AStartOfACartWithMoreTilesThanItMayLoad() async throws {
        try await showWithEffects([(.start, "Ready")])
        await order(.addCart(id: Self.spots, name: "Spots", index: 2, grid: CartGrid(rows: 15, columns: 15)))
        let tiles = (100..<171).map { ModelID("00001010-0000-4000-8000-000000000\($0)") }
        for (index, tile) in tiles.enumerated() {
            try await put(.wait, "Tile", as: tile, in: Self.spots, at: index, tile: Int64(index + 1))
        }
        await order(.setProperty(Self.act(0), .target(Self.spots)))
        let main = list
        await show(Self.spots)
        try await pressTile(2)
        await show(main)
        try await fire(Self.act(0))
        await assertLogged("6 of its cues were not loaded", 1)
        func count(_ state: WireCueState) -> Int { tiles.filter { store.cueStates[$0]?.state == state }.count }
        await assertEventually { count(.loaded) == 64 && count(.running) == 1 }
        await show(Self.spots)
        for (tile, key) in [(tiles[0], "spoken.state.loaded"), (tiles[1], "spoken.state.running")] {
            let node = try XCTUnwrap(wc.cueList.node(tile))
            XCTAssertTrue(wc.cueList.spokenRow(node, asTile: true).contains(loc(key)), key)
        }
    }

    /// S11, P6, P7: a Start on a tile and one in a timeline Group are each one GO on the list; a Load of the cart loads
    /// its idle tile, and a GoTo aimed at the cart leaves GO where it is.
    func testS11P6P7AStartOnATileAndInAGroupAndTheCartAsATarget() async throws {
        try await showWithEffects([(.group, "Both"), (.load, "Tiles"), (.goto, "Cart")])
        let main = list
        await order(.addCart(id: Self.spots, name: "Spots", index: 2, grid: CartGrid(rows: 4, columns: 4)))
        try await put(.start, "Tile", as: Self.music, in: Self.spots, at: 0, target: Self.effects, tile: 1)
        try await put(.wait, "Bell", as: Self.last, in: Self.spots, at: 1, tile: 2)
        await order(
            .setProperty(Self.act(0), .groupMode(type: "timeline", loop: false, shuffle: false)),
            .setProperty(Self.act(1), .target(Self.spots)), .setProperty(Self.act(2), .target(Self.spots)))
        try await put(.start, "Inside", as: Self.act(5), in: main, at: 0, target: Self.effects, parent: Self.act(0))
        await show(Self.spots)
        try await pressTile(1)
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, nil)])
        await show(main)
        try await fire(Self.act(0))
        await assertMarks([(Self.thunder, "cue.state.running"), (Self.wind, nil)])
        try await fire(Self.act(1))
        await assertEventually { self.store.cueStates[Self.last]?.state == .loaded }
        try await fire(Self.act(2))
        XCTAssertNil(wc.masthead.goList, "GO stays on Main")
        XCTAssertEqual(store.engineHeads[main], Self.after)
        await assertMarks([(Self.wind, nil)])
        XCTAssertEqual(list, main)
        await show(Self.spots)
        let bell = try XCTUnwrap(wc.cueList.node(Self.last))
        XCTAssertTrue(wc.cueList.spokenRow(bell, asTile: true).contains(loc("spoken.state.loaded")))
    }

    /// P1, P2: a Stop aimed at the list makes idle at once all that runs there, a paused cue and a Group in its
    /// pre-wait too, and none of it goes on later. A loaded cue, a cue the list started in Main and the playhead stay.
    func testP1P2AStopOfAListWithCuesInEveryState() async throws {
        try await showWithEffects([(.stop, "Quiet")])
        let main = list
        let (storm, band) = (Self.act(6), Self.act(7))
        try await put(.wait, "Music", as: Self.music, in: main, at: 2)
        try await put(.group, "Storm", as: storm, in: Self.effects, at: 2)
        try await put(.wait, "Drops", as: Self.act(8), in: Self.effects, at: 0, parent: storm)
        try await put(.start, "Band", as: band, in: Self.effects, at: 4, target: Self.music)
        try await put(.wait, "Last", as: Self.last, in: Self.effects, at: 5)
        await order(
            .setProperty(storm, .groupMode(type: "timeline", loop: false, shuffle: false)),
            .setProperty(storm, .preWait(2)), .setProperty(storm, .continueMode("auto_continue")),
            .setProperty(Self.rain, .continueMode("auto_follow")))
        try await makeSound(Self.music, Self.rain, Self.thunder)
        await show(Self.effects)
        for cue in [Self.rain, Self.thunder, storm, band] { try await fire(cue) }
        try await pressActive(Self.thunder, \.pauseButton)
        click(Self.wind)
        _ = await app.perform(.loadSelected).value
        try await standBy(Self.last)
        await show(main)
        await assertMarks([
            (Self.rain, "cue.state.running"), (Self.thunder, "cue.state.paused"), (storm, "cue.state.preWaiting"),
            (Self.wind, "cue.state.loaded"),
        ])
        await assertRows([(Self.music, "cue.state.running")])
        try await fire(Self.act(0))
        for _ in 0..<2 {
            await assertMarks([
                (Self.rain, nil), (Self.thunder, nil), (storm, nil), (Self.wind, "cue.state.loaded"), (Self.last, nil),
            ])
            try await assertSounds([(Self.music, 0)])
            try await play(3)
        }
        XCTAssertEqual(store.engineHeads[Self.effects], Self.last)
    }

    /// P3, D5: a Stop aimed at its own list stops the rest of it and not itself, so the cue after it starts; so does
    /// a Fade that stops its own list as it ends.
    func testP3D5AStopAndAFadeAimedAtTheirOwnList() async throws {
        try await showWithEffects([(.stop, "Clear"), (.fade, "Down")])
        let (main, stop, fade) = (list, Self.act(0), Self.act(1))
        try await put(.wait, "Music", as: Self.music, in: main, at: 0)
        try await put(.wait, "Song", as: Self.last, in: main, at: 1)
        try await makeSound(Self.music, Self.last)
        await makeFade(fade, db: -60, stops: true)
        await order(
            .setProperty(stop, .target(main)), .setProperty(fade, .target(main)),
            .setProperty(stop, .continueMode("auto_continue")), .setProperty(fade, .continueMode("auto_follow")))
        try await put(.wait, "Then", as: Self.act(5), in: main, at: 3)
        try await fire(Self.music)
        try await fire(Self.last)
        await assertRows([(Self.music, "cue.state.running"), (Self.last, "cue.state.running")])
        try await fire(stop)
        await assertRows([(Self.music, nil), (Self.last, nil), (Self.act(5), "cue.state.running")])

        try await fire(Self.music)
        try await fire(fade)
        try await play(1)
        await assertRows([(Self.music, "cue.state.running"), (Self.after, nil)])
        try await play(1)
        await assertRows([(Self.music, nil), (Self.act(5), nil), (Self.after, "cue.state.running")])
    }

    /// P4: a Pause aimed at the list holds a looping sound and a cue in its pre-wait, whose times stand, while Main's
    /// plays on; Resume All goes on from there.
    func testP4TheTimesOfAPausedListStandAndGoOn() async throws {
        try await showWithEffects([(.pause, "Hold")])
        let main = list
        try await put(.wait, "Music", as: Self.music, in: main, at: 0)
        try await makeSound(Self.music, Self.rain, Self.thunder)
        await order(
            .setProperty(Self.rain, .kindFields(["last_slice_play_count": SlicePlay.endless.json])),
            .setProperty(Self.thunder, .preWait(4)))
        await show(Self.effects)
        try await fire(Self.rain)
        try await fire(Self.thunder)
        await show(main)
        try await fire(Self.music)
        try await play(1)
        try await fire(Self.act(0))
        await assertMarks([(Self.rain, "cue.state.paused"), (Self.thunder, "cue.state.paused")])
        await show(Self.effects)
        func times() -> [String?] { [cellText(Self.rain, "duration"), cellText(Self.thunder, "preWait")] }
        let stood = times()
        try await play(3)
        await sync()
        XCTAssertEqual(times(), stood)
        try await assertSounds([(Self.music, 0)])
        let held = try await loud(Self.rain)
        XCTAssertEqual(held, 0)
        try await pressKey("]", code: 30)
        await assertRows([(Self.rain, "cue.state.running"), (Self.thunder, "cue.state.preWaiting")])
        try await assertSounds([(Self.rain, 0)])
        await assertEventually { times()[0] != stood[0] && times()[1] != stood[1] }
        try await play(3)
        await assertRows([(Self.thunder, "cue.state.running")])
    }

    /// P5: a Reset aimed at the list makes all of it idle and unloaded, in its first colour, and each cue starts again
    /// at its saved level and target; the playhead stays.
    func testP5AResetOfAListPutsItsCuesBack() async throws {
        try await showWithEffects([(.fade, "Down"), (.target, "Turn"), (.reset, "Fresh")])
        let main = list
        try await put(.wait, "Other", as: Self.act(5), in: main, at: 4)
        try await put(.wait, "Last", as: Self.last, in: Self.effects, at: 3)
        let aim = try XCTUnwrap(NewCueKind.start.cueJSON(id: "x", patch: nil, target: Self.after)?["kind"])
        await order(
            .setNumber(Self.act(5), "55"), .setProperty(Self.thunder, .kind(aim)),
            .setProperty(Self.act(1), .target(Self.thunder)),
            .setProperty(Self.act(1), .kindFields(["new_target": .string(Self.act(5).raw)])),
            .setProperty(Self.rain, .color("red")), .setProperty(Self.rain, .secondColor("green")))
        try await makeSound(Self.rain)
        await makeFade(Self.act(0), db: -20)
        func tint() -> NSColor? {
            let outline = wc.cueList.outlineView
            guard let node = wc.cueList.node(Self.rain) else { return nil }
            return (outline.rowView(atRow: outline.row(forItem: node), makeIfNecessary: true) as? CueRowView)?.tint
        }
        await show(Self.effects)
        try await fire(Self.rain)
        await assertEventually("its second colour") { tint() == CueKindStyle.colours["green"]?.tint }
        click(Self.wind)
        _ = await app.perform(.loadSelected).value
        try await standBy(Self.last)
        await show(main)
        try await fire(Self.act(0))
        try await fire(Self.act(1))
        try await play(2)
        try await assertSounds([(Self.rain, -20)])
        await assertMarks([(Self.wind, "cue.state.loaded")])
        try await fire(Self.act(2))
        await assertMarks([(Self.rain, nil), (Self.wind, nil)])
        XCTAssertEqual(store.engineHeads[Self.effects], Self.last)
        await show(Self.effects)
        await assertEventually("its first colour") { tint() == CueKindStyle.colours["red"]?.tint }
        try await fire(Self.rain)
        try await assertSounds([(Self.rain, 0)])
        try await fire(Self.thunder)
        await show(main)
        await assertRows([(Self.after, "cue.state.running"), (Self.act(5), nil)])
    }

    /// P6: GO on the list plays the cue a Load aimed at the list put at five seconds, from there.
    func testP6GoOnTheListPlaysTheLoadedCueFromItsPoint() async throws {
        try await showWithEffects([(.load, "Ready")])
        try await makeSound(Self.rain)
        await order(.setProperty(Self.act(0), .loadToTime(5)))
        try await space()
        await assertMarks([(Self.rain, "cue.state.loaded"), (Self.thunder, nil)])
        await show(Self.effects)
        try await space()
        await assertRows([(Self.rain, "cue.state.running")])
        await assertEventually { (5.0..<6.0).contains(self.store.progress[Self.rain]?.position ?? 0) }
        XCTAssertEqual(store.engineHeads[Self.effects], Self.thunder)
    }

    /// P8: disarmed by a Disarm, the list does nothing for its own hotkey or a Start, which the log says, while GO on it by
    /// hand works and what plays there plays on; armed again, its hotkey does.
    func testP8ADisarmedListsHotkeyAStartAndAGoByHand() async throws {
        try await showWithEffects([(.disarm, "Safe"), (.start, "Next"), (.arm, "Live")])
        let main = list
        await order(
            .setCueListProperty(Self.effects, .triggers(hotkey: KeyChord("j").hotkeyJSON, enabled: true)))
        await show(Self.effects)
        try await space()
        await show(main)
        try await fire(Self.act(0))
        try await space()
        try await pressKey("j", code: 38)
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, nil)])
        await assertLogged("is disarmed; it does not start", 2)
        await show(Self.effects)
        try await space()
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, "cue.state.running")])
        await show(main)
        try await fire(Self.act(2))
        try await pressKey("j", code: 38)
        await assertMarks([(Self.wind, "cue.state.running")])
    }

    /// Rain at 0 dB and, in the Group Storm, Drops at -6 dB play in Effects, whose playhead is on Wind, and Music
    /// plays in Main.
    private func soundsToFade() async throws -> (main: ModelID, drops: ModelID) {
        let (main, drops) = (list, Self.act(8))
        try await put(.wait, "Music", as: Self.music, in: main, at: 0)
        await order(.removeCue(Self.thunder))
        try await put(.group, "Storm", as: Self.thunder, in: Self.effects, at: 1)
        try await put(.wait, "Drops", as: drops, in: Self.effects, at: 0, parent: Self.thunder)
        await order(.setProperty(Self.thunder, .groupMode(type: "timeline", loop: false, shuffle: false)))
        try await makeSound(Self.music, Self.rain, Self.wind)
        try await makeSound(drops, db: -6)
        try await fire(Self.music)
        await show(Self.effects)
        try await fire(Self.rain)
        try await fire(Self.thunder)
        await show(main)
        return (main, drops)
    }

    /// D1, D2: a Fade of the list moves each sound playing there by its dB, one in a Group too; Main's sound and one
    /// that starts in the list meanwhile keep their level.
    func testD1D2AFadeOfAListIsRelativeAndSparesWhatStartsLater() async throws {
        try await showWithEffects([(.fade, "Down")])
        let (_, drops) = try await soundsToFade()
        await makeFade(Self.act(0), db: -20)
        try await fire(Self.act(0))
        try await play(0.8)
        for id in [Self.rain, drops] { await assertEventually { self.store.cueStates[id]?.state == .fading } }
        await show(Self.effects)
        try await space()
        try await play(1.5)
        try await assertSounds([(Self.rain, -20), (drops, -26), (Self.wind, 0), (Self.music, 0)])
        for id in [Self.rain, drops, Self.wind] { XCTAssertEqual(store.cueStates[id]?.state, .running) }
        await assertRows([(Self.rain, "cue.state.running"), (Self.wind, "cue.state.running")])
    }

    /// D3, D4: a Fade that stops the list as it ends stops a paused cue and one started meanwhile too, which plays at
    /// its own level till then; the cue after the Fade starts then, and Main's plays on.
    func testD3D4AFadeThatStopsTheListTakesPausedAndLaterCues() async throws {
        try await showWithEffects([(.fade, "Down")])
        let (main, _) = try await soundsToFade()
        await makeFade(Self.act(0), db: -120, stops: true)
        await order(.setProperty(Self.act(0), .continueMode("auto_follow")))
        try await pressActive(Self.rain, \.pauseButton)
        try await fire(Self.act(0))
        try await play(0.6)
        await show(Self.effects)
        try await space()
        try await assertSounds([(Self.wind, 0)])
        await assertRows([
            (Self.rain, "cue.state.paused"), (Self.thunder, "cue.state.running"), (Self.wind, "cue.state.running"),
        ])
        await show(main)
        await assertRows([(Self.after, nil)])
        try await play(1)
        await assertMarks([(Self.rain, nil), (Self.thunder, nil), (Self.wind, nil)])
        await assertRows([(Self.after, "cue.state.running"), (Self.music, "cue.state.running")])
    }

    /// D6: paused, the Fade holds the levels and goes on from them; stopped, they stay and nothing stops; Revert puts
    /// them back.
    func testD6AFadeOfAListPausedStoppedAndReverted() async throws {
        try await showWithEffects([(.fade, "Down")])
        let (_, drops) = try await soundsToFade()
        let fade = Self.act(0)
        await makeFade(fade, db: -20, stops: true)
        try await fire(fade)
        try await play(0.7)
        try await pressActive(fade, \.pauseButton)
        let held = try await loud(Self.rain)
        XCTAssertTrue((0.012...0.08).contains(held), "part of the way: \(held)")
        try await play(3)
        let after = try await loud(Self.rain)
        XCTAssertEqual(after, held, accuracy: 0.001, "it holds")
        try await pressActive(fade, \.pauseButton)
        try await play(0.3)
        try await pressActive(fade, \.panicButton)
        let stopped = try await loud(Self.rain)
        XCTAssertLessThan(stopped, held, "it went on")
        try await play(3)
        let still = try await loud(Self.rain)
        XCTAssertEqual(still, stopped, accuracy: 0.001)
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, "cue.state.running")])
        wc.cueList.select([fade])
        await chooseRevert(listDelegate, fade)
        try await play(0.5)
        try await assertSounds([(Self.rain, 0), (drops, -6)])
    }

    /// D7: with nothing playing in the list, a Fade of it runs its time, is in no warning, and the cue after it starts.
    func testD7AFadeOfAnIdleListRunsItsTime() async throws {
        try await showWithEffects([(.fade, "Down")])
        await makeFade(Self.act(0), db: -20)
        await order(.setProperty(Self.act(0), .continueMode("auto_follow")))
        try await space()
        try await play(1)
        await assertRows([(Self.act(0), "cue.state.running"), (Self.after, nil)])
        try await play(1.5)
        await assertRows([(Self.act(0), nil), (Self.after, "cue.state.running")])
        await assertMarks([(Self.rain, nil)])
        XCTAssertFalse(isWarned(Self.act(0)))
    }

    /// X2: copied and pasted in its show, a Start keeps the list; in another show it has no target and is broken, though a
    /// list there has that number.
    func testX2ACueAimedAtAListCopiedAndPasted() async throws {
        try await showWithEffects([(.start, "Storm")])
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        addTeardownBlock { @MainActor in board.releaseGlobally() }
        func pasted() async throws -> ModelID {
            wc.editor.pasteboard = board
            let before = Set(wc.cueList.roots.map(\.id))
            await wc.editor.paste()
            await assertEventually("the copy") { self.wc.cueList.roots.count == before.count + 1 }
            return try XCTUnwrap(wc.cueList.roots.map(\.id).first { !before.contains($0) })
        }
        wc.editor.pasteboard = board
        let copied = await wc.editor.copySelection()
        XCTAssertTrue(copied)
        let here = try await pasted()
        await assertEventually { self.targetWords(here) == "E" && self.status(here, 1) == nil }

        let first = doc
        await app.newWorkspace()
        await assertEventually { self.app.windows.count == 2 }
        doc = try XCTUnwrap(app.windows.keys.first { $0 != first })
        await assertEventually { self.store.model != nil && self.wc.cueList.listID != nil }
        await order(
            .addCueList(id: Self.spots, name: "Effects", index: 1), .setCueListNumber(id: Self.spots, number: "E"))
        let there = try await pasted()
        await assertEventually { self.targetWords(there) == "?" && self.status(there, 1) == loc("cue.state.broken") }
        XCTAssertNil(store.model?.cue(there)?.raw["kind"]?["target"]?.stringValue)
    }

    /// X3: each kind of cue that can be aimed at a list and at a cart, saved, closed and opened: aimed as before, with
    /// nothing to warn of.
    func testX3EveryPairSavedClosedAndOpened() async throws {
        let kinds: [NewCueKind] = [.start, .stop, .pause, .load, .reset, .goto, .arm, .disarm, .fade]
        try await showWithEffects(kinds.map { ($0, $0.rawValue) })
        let main = list
        await order(
            .addCart(id: Self.spots, name: "Spots", index: 2, grid: CartGrid(rows: 4, columns: 4)),
            .setCueListNumber(id: Self.spots, number: "S"))
        var wanted = kinds.indices.map { (Self.act($0), "E") }
        for (index, kind) in kinds.enumerated() {
            let id = ModelID("00001010-0000-4000-8000-00000000020\(index)")
            try await put(kind, "\(kind.rawValue) tiles", as: id, in: main, at: index, target: Self.spots)
            wanted.append((id, "S"))
        }
        for fade in [Self.act(8), wanted[17].0] { await setFade(fade, master: -20, outputs: []) }
        let url = engine.folder.appendingPathComponent("Pairs.openlab")
        app.pickSaveURL = { _, _ in SaveTarget(url: url) }
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        await assertEventually("nothing is unsaved") { self.store.document?.dirty == false }
        app.alerts = ScriptedAlerts()
        let before = store.model?.cueLists.map { $0.cues.map(\.raw) }
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed)
        await assertEventually { self.app.windows.isEmpty }
        await app.openWorkspace(url: url)
        await assertEventually { self.app.windows.count == 1 }
        doc = try XCTUnwrap(app.windows.keys.first)
        await assertEventually { self.store.model != nil && self.wc.cueList.listID == main }
        XCTAssertEqual(store.model?.cueLists.map { $0.cues.map(\.raw) }, before)
        for (cue, number) in wanted {
            await assertEventually("\(cue)") { self.targetWords(cue) == number && self.status(cue, 1) == nil }
            XCTAssertFalse(isWarned(cue), "\(cue)")
        }
    }

    /// X4: a Target cue run makes a Start a GO on the list while its cell still shows its saved target; reset, the Start
    /// starts that one again.
    func testX4ATargetCueAimsAStartAtTheListUntilItIsReset() async throws {
        try await showWithEffects([(.target, "Turn"), (.start, "Storm"), (.reset, "Fresh")])
        let (turn, storm, fresh) = (Self.act(0), Self.act(1), Self.act(2))
        await order(
            .setNumber(Self.after, "44"), .setProperty(storm, .target(Self.after)), .setProperty(turn, .target(storm)),
            .setProperty(turn, .kindFields(["new_target": .string(Self.effects.raw)])),
            .setProperty(fresh, .target(storm)))
        await assertEventually { self.status(turn, 1) == nil && self.targetWords(storm) == "44" }
        try await space()
        try await space()
        await assertMarks([(Self.rain, "cue.state.running"), (Self.thunder, nil)])
        await assertRows([(Self.after, nil)])
        XCTAssertEqual(targetWords(storm), "44")
        try await space()
        try await fire(storm)
        await assertRows([(Self.after, "cue.state.running")])
        await assertMarks([(Self.thunder, nil)])
    }

    /// X5: a Start's target set to the list by its number over OSC, as a console does, is in its Target cell; a number
    /// nothing has changes nothing.
    func testX5AConsolesTargetShowsInTheCell() async throws {
        try await showWithEffects([(.start, "Storm")])
        let storm = Self.act(0)
        await order(.setNumber(storm, "7"), .setNumber(Self.after, "44"), .setProperty(storm, .target(Self.after)))
        await assertEventually { self.targetWords(storm) == "44" }
        await order(.setOscRights(nil, .all))
        let port = try await store.listenOnOwnOscPort()
        let console = try XCTUnwrap(OscTcpClient(port: port))
        console.send("/cue/7/cueTargetNumber", string: "E")
        await assertEventually("the list's number") { self.targetWords(storm) == "E" }
        await assertEventually("not broken") { self.status(storm, 1) == nil }
        console.send("/cue/7/cueTargetNumber", string: "nothing")
        // Answered after it: the engine has read the one before.
        console.send("/cue/7/cueTargetNumber")
        XCTAssertNotNil(console.reply())
        await sync()
        XCTAssertEqual(targetWords(storm), "E")
        try await standBy(storm)
        try await space()
        await assertMarks([(Self.rain, "cue.state.running")])
    }

    // MARK: Cues dragged with Option held

    private static func wait(_ n: Int) -> ModelID {
        ModelID("00001025-0000-4000-8000-" + String(repeating: "0", count: 12 - "\(n)".count) + "\(n)")
    }

    /// `count` Waits, numbered from 1, with cue 1 clicked.
    private func waits(_ count: Int) async throws {
        wc.cueList.isLeftButtonDown = { false }
        for n in 1...count {
            try await put(.wait, "Wait \(n)", as: Self.wait(n), in: list, at: n - 1)
            await order(.setNumber(Self.wait(n), "\(n)"))
        }
        await assertEventually("the cues are listed") { self.wc.cueList.roots.count == count }
        try await standBy(Self.wait(1))
    }

    /// What the system tells the list of a drag of the selected cues: Option leaves the copy alone of what the drag
    /// allows. (A real drag session needs a real mouse.)
    private func pickUp(_ ids: [ModelID], option: Bool) throws -> ToolbarDrag {
        let cueList = wc.cueList
        cueList.selectAsUser(ids)
        let node = try XCTUnwrap(cueList.node(ids[0]))
        let item = cueList.outlineView(cueList.outlineView, pasteboardWriterForItem: node)
        cueList.dragged = CueEditor.topLevel(ids.compactMap(cueList.node))
        let drag = ToolbarDrag(try XCTUnwrap(item as? NSPasteboardItem), from: cueList.outlineView)
        drag.draggingDestinationWindow = wc.window
        hold(drag, option: option)
        return drag
    }

    private func hold(_ drag: ToolbarDrag, option: Bool) {
        drag.draggingSourceOperationMask = option ? .copy : [.copy, .move]
    }

    /// The pointer goes over `cue`'s row, `height` of the way down it; what the pointer then shows.
    private func hover(
        _ drag: ToolbarDrag, _ cue: ModelID, _ height: CGFloat, column: String = "name", entering: Bool = false
    ) throws -> NSDragOperation {
        let outline = wc.cueList.outlineView
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let row = outline.row(forItem: try XCTUnwrap(wc.cueList.node(cue)))
        // No pointer is over a row out of view, as on a small screen, and AppKit refuses a drop there.
        outline.scrollRowToVisible(row)
        let cell = outline.frameOfCell(
            atColumn: outline.column(withIdentifier: NSUserInterfaceItemIdentifier(column)), row: row)
        let point = NSPoint(x: cell.midX, y: cell.minY + cell.height * height)
        drag.draggingLocation = outline.convert(point, to: nil)
        return entering ? outline.draggingEntered(drag) : outline.draggingUpdated(drag)
    }

    /// The button is let go; whether the list took the cues.
    @discardableResult
    private func letGo(_ drag: ToolbarDrag) -> Bool {
        let outline = wc.cueList.outlineView
        let taken = outline.performDragOperation(drag)
        outline.concludeDragOperation(drag)
        wc.cueList.dragged = []
        return taken
    }

    private func optionDrag(_ ids: [ModelID], _ cue: ModelID, _ height: CGFloat) throws {
        let drag = try pickUp(ids, option: true)
        XCTAssertEqual(try hover(drag, cue, height, entering: true), .copy)
        XCTAssertTrue(letGo(drag))
    }

    /// The names of the rows, a child's after a `>` for each level.
    private var rowNames: [String] {
        func walk(_ nodes: [CueNode], _ depth: Int) -> [String] {
            nodes.flatMap { [String(repeating: ">", count: depth) + $0.cue.name] + walk($0.children, depth + 1) }
        }
        return walk(wc.cueList.roots, 0)
    }

    private var edits: Int {
        wire.sent.filter { if case .command = $0 { return true } else { return false } }.count
    }

    /// C1: a playing cue dropped with Option held stays and plays on; its copy, idle and with no number, is where it
    /// was let go and is selected. One undo takes it out, and it is saved with the show. The clipboard is left alone.
    func testC1OptionDropLeavesACopy() async throws {
        try await waits(5)
        let board = NSPasteboard.withUniqueName()
        board.clearContents()
        board.setString("kept", forType: .string)
        wc.cuePasteboard = board
        let second = Self.wait(2)
        try await fire(second)
        await assertRows([(second, "cue.state.running")])
        try optionDrag([second], Self.wait(4), 0.9)
        let copied = ["Wait 1", "Wait 2", "Wait 3", "Wait 4", "Wait 2", "Wait 5"]
        await assertEventually("the copy") { self.rowNames == copied }
        let made = wc.cueList.roots[4]
        XCTAssertNil(made.cue.number)
        await assertEventually("it is selected") { self.wc.cueList.selectedIDs() == [made.id] }
        await assertEventually("and stands by, as after a paste") { self.store.engineHeads[self.list] == made.id }
        await assertRows([(made.id, nil), (second, "cue.state.running")])
        XCTAssertEqual(board.string(forType: .string), "kept")
        await wc.editor.undo()
        await assertEventually("undone") { self.rowNames == (1...5).map { "Wait \($0)" } }
        await assertRows([(second, "cue.state.running")])
        await wc.editor.redo()
        await assertEventually("redone") { self.rowNames == copied }

        _ = await app.perform(.stopAll).value
        await assertRows([(second, nil)])
        let url = engine.folder.appendingPathComponent("Copied.openlab")
        app.pickSaveURL = { _, _ in SaveTarget(url: url) }
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        await assertEventually("nothing is unsaved") { self.store.document?.dirty == false }
        app.alerts = ScriptedAlerts()
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed)
        await assertEventually { self.app.windows.isEmpty }
        await app.openWorkspace(url: url)
        await assertEventually { self.app.windows.count == 1 }
        doc = try XCTUnwrap(app.windows.keys.first)
        await assertEventually { self.store.model != nil && self.rowNames == copied }
    }

    /// C2: the key as the button is let go decides, whatever it was before; over a Target cell it turns the target into
    /// a copy between the rows, and the cell's outline goes.
    func testC2TheKeyDecidesAtTheDrop() async throws {
        try await waits(3)
        var drag = try pickUp([Self.wait(1)], option: false)
        XCTAssertEqual(try hover(drag, Self.wait(3), 0.9, entering: true), .move)
        hold(drag, option: true)
        XCTAssertEqual(try hover(drag, Self.wait(3), 0.9), .copy, "the badge comes with the key")
        hold(drag, option: false)
        XCTAssertEqual(try hover(drag, Self.wait(3), 0.9), .move, "and goes with it")
        XCTAssertTrue(letGo(drag))
        await assertEventually("moved") { self.rowNames == ["Wait 2", "Wait 3", "Wait 1"] }
        try optionDrag([Self.wait(2)], Self.wait(3), 0.9)
        await assertEventually("copied") { self.rowNames == ["Wait 2", "Wait 3", "Wait 2", "Wait 1"] }

        let stop = Self.act(0)
        try await put(.stop, "Quiet", as: stop, in: list, at: 4)
        await assertEventually { self.wc.cueList.node(stop) != nil }
        let before = rowNames
        let outlined = { self.wc.cueList.targetOutline.superview != nil }
        drag = try pickUp([stop], option: false)
        _ = try hover(drag, Self.wait(3), 0.5, column: "target", entering: true)
        XCTAssertTrue(outlined(), "the outline shows")
        hold(drag, option: true)
        XCTAssertEqual(try hover(drag, Self.wait(3), 0.5, column: "target"), .copy)
        XCTAssertFalse(outlined(), "and goes with the key")
        XCTAssertTrue(letGo(drag))
        await assertEventually("copied") { self.rowNames.count == before.count + 1 }
        XCTAssertNil(store.model?.cue(stop)?.raw["kind"]?["target"]?.stringValue, "no target was set")
        await wc.editor.undo()
        await assertEventually { self.rowNames == before }
        drag = try pickUp([stop], option: false)
        _ = try hover(drag, Self.wait(3), 0.5, column: "target", entering: true)
        XCTAssertTrue(letGo(drag))
        await assertEventually("the target") { self.targetWords(stop) == "3" }
        XCTAssertEqual(rowNames, before, "nothing moved or was copied")
    }

    /// C3: a sound, a Fade of it and a group, dropped near the end of a list scrolled there during the drag, are copied
    /// together in list order; the copied Fade acts on the copied sound. Copied alone, a Fade keeps its target.
    func testC3AGroupAndWhatActsOnIt() async throws {
        try await waits(60)
        let (sound, fade, act) = (Self.wait(101), Self.wait(102), Self.wait(103))
        try await put(.wait, "Rain", as: sound, in: list, at: 30)
        try await makeSound(sound)
        try await put(.fade, "Down", as: fade, in: list, at: 31, target: sound)
        try await put(.group, "Act", as: act, in: list, at: 32)
        for n in 0...1 { try await put(.wait, "In \(n)", as: Self.wait(110 + n), in: list, at: n, parent: act) }
        await assertEventually { self.wc.cueList.node(act)?.children.count == 2 }
        let outline = wc.cueList.outlineView
        outline.scrollRowToVisible(outline.row(forItem: try XCTUnwrap(wc.cueList.node(act))))
        // Selected bottom to top: they are copied in list order all the same.
        let drag = try pickUp([act, fade, sound], option: true)
        XCTAssertEqual(try hover(drag, act, 0.9, entering: true), .copy)
        outline.scrollRowToVisible(outline.numberOfRows - 1)
        XCTAssertEqual(try hover(drag, Self.wait(60), 0.9), .copy)
        XCTAssertTrue(letGo(drag))
        await assertEventually("the copies") {
            self.rowNames.suffix(6) == ["Wait 60", "Rain", "Down", "Act", ">In 0", ">In 1"]
        }
        let made = Array(wc.cueList.roots.suffix(3))
        func target(_ id: ModelID) -> String? { store.model?.cue(id)?.raw["kind"]?["target"]?.stringValue }
        XCTAssertEqual(target(made[1].id), made[0].id.raw)
        XCTAssertEqual(target(fade), sound.raw)
        XCTAssertNotEqual(made[0].id, sound)
        await assertEventually { self.wc.cueList.selectedIDs() == made.map(\.id) }

        try optionDrag([fade], act, 0.05)
        await assertEventually("the lone copy") { self.wc.cueList.roots.count == 67 }
        let lone = wc.cueList.roots[32]
        XCTAssertEqual(lone.cue.name, "Down")
        XCTAssertNotEqual(lone.id, fade)
        XCTAssertEqual(target(lone.id), sound.raw)
    }

    /// C4: a copy goes in between the children of an open group, last in a closed one, and a group's copy into that
    /// group, as it was.
    func testC4IntoAGroup() async throws {
        try await waits(1)
        let (open, shut) = (Self.wait(201), Self.wait(202))
        for (n, group) in [open, shut].enumerated() {
            try await put(.group, ["Open", "Shut"][n], as: group, in: list, at: n + 1)
            for child in 1...2 {
                let id = Self.wait(210 + n * 10 + child)
                try await put(.wait, "\(n)\(child)", as: id, in: list, at: child - 1, parent: group)
            }
        }
        await assertEventually { self.wc.cueList.node(shut)?.children.count == 2 }
        let outline = wc.cueList.outlineView
        outline.expandItem(wc.cueList.node(open))
        outline.collapseItem(wc.cueList.node(shut))
        let one = Self.wait(1)
        try optionDrag([one], Self.wait(212), 0.05)
        await assertEventually("between the children") {
            self.rowNames == ["Wait 1", "Open", ">01", ">Wait 1", ">02", "Shut", ">11", ">12"]
        }
        try optionDrag([one], shut, 0.5)
        await assertEventually("last in the closed one") {
            self.rowNames.suffix(4) == ["Shut", ">11", ">12", ">Wait 1"]
        }
        // Into itself: refused as a move, a copy as it was with the key.
        let drag = try pickUp([open], option: false)
        XCTAssertEqual(try hover(drag, Self.wait(212), 0.05, entering: true), [])
        hold(drag, option: true)
        XCTAssertEqual(try hover(drag, Self.wait(212), 0.05), .copy)
        XCTAssertTrue(letGo(drag))
        await assertEventually("the group in itself") {
            self.rowNames.prefix(9) == [
                "Wait 1", "Open", ">01", ">Wait 1", ">Open", ">>01", ">>Wait 1", ">>02", ">02",
            ]
        }
    }

    /// C5: with Option held nothing is made on a cart's tile, when the drag leaves or is given up, of a cue somebody
    /// deleted meanwhile, or in Show Mode, whether it is on as the drag starts or came on during it.
    func testC5RefusedPlaces() async throws {
        try await waits(3)
        let before = rowNames
        var sent = edits
        // Esc, or let go outside: the system tells the list that the drag left and ended, and drops nothing.
        var drag = try pickUp([Self.wait(1)], option: true)
        XCTAssertEqual(try hover(drag, Self.wait(2), 0.9, entering: true), .copy)
        wc.cueList.outlineView.draggingExited(drag)
        wc.cueList.dragged = []
        XCTAssertEqual(edits, sent)

        drag = try pickUp([Self.wait(3)], option: true)
        XCTAssertEqual(try hover(drag, Self.wait(2), 0.9, entering: true), .copy)
        await order(.removeCue(Self.wait(3)))
        await assertEventually { self.wc.cueList.node(Self.wait(3)) == nil }
        sent = edits
        XCTAssertEqual(try hover(drag, Self.wait(2), 0.9), [], "the cue is gone")
        XCTAssertFalse(letGo(drag))

        drag = try pickUp([Self.wait(1)], option: true)
        XCTAssertEqual(try hover(drag, Self.wait(2), 0.9, entering: true), .copy)
        for on in [true, false] {
            wc.setShowMode(on)
            await assertEventually { self.store.showMode == on && self.wc.cueList.isEditLocked == on }
            XCTAssertEqual(try hover(drag, Self.wait(2), 0.9), [], "Show Mode came on")
        }
        XCTAssertFalse(letGo(drag))
        wc.setShowMode(true)
        await assertEventually { self.wc.cueList.isEditLocked }
        let node = try XCTUnwrap(wc.cueList.node(Self.wait(1)))
        XCTAssertNil(wc.cueList.outlineView(wc.cueList.outlineView, pasteboardWriterForItem: node), "none starts")
        wc.setShowMode(false)
        await assertEventually { !self.wc.cueList.isEditLocked }
        await sync()
        XCTAssertEqual(rowNames, Array(before.dropLast()))
        XCTAssertEqual(edits, sent, "no edit was sent")

        let tile = Self.wait(300)
        await order(.addCart(id: Self.spots, name: "Spots", index: 1, grid: CartGrid(rows: 4, columns: 4)))
        try await put(.wait, "Tile", as: tile, in: Self.spots, at: 0, tile: 1)
        await show(Self.spots)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let grid = wc.cueList.cartGrid
        let empty = try XCTUnwrap(grid.tile(at: CartPosition(row: 2, column: 2)))
        let item = NSPasteboardItem()
        item.setString(tile.raw, forType: CueListViewController.dragType)
        drag = ToolbarDrag(item, from: grid)
        drag.draggingLocation = empty.convert(NSPoint(x: empty.bounds.midX, y: empty.bounds.midY), to: nil)
        sent = edits
        hold(drag, option: true)
        XCTAssertEqual(grid.draggingUpdated(drag), [])
        XCTAssertFalse(grid.performDragOperation(drag))
        await sync()
        XCTAssertEqual(edits, sent)
        hold(drag, option: false)
        XCTAssertEqual(grid.draggingUpdated(drag), .move, "without the key it is moved")
    }

    /// Too much for one message is refused with the reason, and the connection stays.
    func testCopiesTooLargeForOneMessageAreRefusedAndSaySo() async throws {
        try await waits(2)
        let notes = String(repeating: "n", count: 60_000)
        let ids = (0..<20).map { Self.wait(400 + $0) }
        for (n, id) in ids.enumerated() {
            try await put(.wait, "Long \(n)", as: id, in: list, at: 2 + n)
            await order(.setProperty(id, .notes(notes)))
        }
        await assertEventually { self.wc.cueList.roots.count == 22 }
        var said: [String] = []
        wc.editor.notify = { said.append($0) }
        let sent = edits
        try optionDrag(ids, Self.wait(1), 0.9)
        await assertEventually { said == [loc("edit.error.tooMuchToCopy")] }
        XCTAssertEqual(edits, sent)
        XCTAssertEqual(wc.cueList.roots.count, 22)
    }
}

/// What the cue list draws, on the real engine: the status, cue-type and Duration cells are rendered
/// and their pixels read, so what a test sees is what is on screen.
@MainActor
final class CueListDrawingTests: XCTestCase {
    typealias H = CueListHarness
    private let ten: ModelID = "00000000-0000-0000-0000-00000000000a"
    private let five: ModelID = "00000000-0000-0000-0000-0000000000f2"
    private let memo: ModelID = "00000000-0000-0000-0000-0000000000f3"
    private let loopGroup: ModelID = "00000000-0000-0000-0000-0000000000f4"
    private var window: NSWindow?

    override func tearDown() async throws {
        window?.close()
        window = nil
    }

    /// Audio cue 1 (10 s), Audio cue 2 (5 s), Memo cue 3: the Demo show with its cues replaced.
    private func timingRig(loopsForever: Bool = false, loopingGroup: Bool = false, rate: Double = 1) async throws
        -> Rig
    {
        let (five, memo, loopGroup) = (self.five, self.memo, self.loopGroup)
        return try await Rig.open(
            "Demo",
            edit: { folder in
                let media = folder.appendingPathComponent("media")
                try writeWAV(media.appendingPathComponent("ten.wav"), seconds: 10)
                try writeWAV(media.appendingPathComponent("five.wav"), seconds: 5)
                try editShow(folder.appendingPathComponent("Demo.openlab")) { ws in
                    guard var list = ws["cue_lists"]?.arrayValue?.first, var one = list["cues"]?.arrayValue?.first,
                        var kind = one["kind"]
                    else { return }
                    kind.set("media", .string("media/ten.wav"))
                    // The Demo loops until devamped (no duration); `loopsForever` keeps that for cue 1 only.
                    kind.set("last_slice_play_count", .int(loopsForever ? 0 : 1))
                    var oneKind = kind
                    if rate != 1 { oneKind.set("rate", .double(rate)) }
                    one.set("kind", oneKind)
                    var two = one
                    two.set("id", .string(five.raw))
                    two.set("number", .string("2"))
                    two.set("name", .string("Two"))
                    kind.set("media", .string("media/five.wav"))
                    kind.set("last_slice_play_count", .int(1))
                    two.set("kind", kind)
                    var note = one
                    note.set("id", .string(memo.raw))
                    note.set("number", .string("3"))
                    note.set("name", .string("Note"))
                    note.set("kind", .object(["type": .string("memo")]))
                    if loopingGroup {
                        // A pre-show loop: a looping playlist group has no end to count down to.
                        var group = note
                        group.set("id", .string(loopGroup.raw))
                        group.set("number", .string("4"))
                        group.set("name", .string("Pre-show"))
                        // A Wait child keeps the group busy without mixing audio for an hour of device time.
                        var child = one
                        child.set("kind", .object(["type": .string("wait"), "duration": .double(10)]))
                        group.set(
                            "kind",
                            .object([
                                "type": .string("group"),
                                "mode": .object([
                                    "type": .string("playlist"), "loop": .bool(true), "shuffle": .bool(false),
                                ]),
                                "children": .array([child]),
                            ]))
                        list.set("cues", .array([group, two, note]))
                    } else {
                        list.set("cues", .array([one, two, note]))
                    }
                    var lists = ws["cue_lists"]?.arrayValue ?? []
                    lists[0] = list
                    ws.set("cue_lists", .array(lists))
                }
            })
    }

    /// The cue list in a key window with the table focused, so a selected row is drawn as the user sees it.
    private func harness(_ rig: Rig) async throws -> H {
        let h = try await H(rig: rig)
        let w = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1000, height: 400), styleMask: [.titled, .resizable],
            backing: .buffered, defer: false)
        w.isReleasedWhenClosed = false
        w.appearance = NSAppearance(named: .aqua)  // the pixel checks assume dark icons on a light row
        w.contentView = h.vc.view
        w.makeKeyAndOrderFront(nil)
        w.makeFirstResponder(h.spy)
        window = w
        w.layoutIfNeeded()
        return h
    }

    /// The rendered pixels (0...1 RGB) of one cell of a row, as drawn inside the row (selection and
    /// alternating background included).
    private func pixels(_ h: H, _ column: String, _ id: ModelID) throws -> Pixels {
        try pixels(h.spy, column, item: h.vc.node(id))
    }

    /// The same on a dark list, where the playhead's pointer is white.
    private func darkPixels(_ h: H, _ column: String, _ id: ModelID) throws -> Pixels {
        h.spy.appearance = NSAppearance(named: .darkAqua)
        return try pixels(h.spy, column, item: h.vc.node(id), background: .black, fromRowEdge: true)
    }

    private func pixels(
        _ outline: NSOutlineView, _ column: String, item: Any?, background: NSColor = .white,
        fromRowEdge: Bool = false
    ) throws -> Pixels {
        let row = outline.row(forItem: item)
        let col = outline.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        XCTAssertGreaterThanOrEqual(row, 0)
        let rowView = try XCTUnwrap(outline.rowView(atRow: row, makeIfNecessary: true))
        rowView.layoutSubtreeIfNeeded()
        let cell = outline.frameOfCell(atColumn: col, row: row)
        let rowFrame = outline.rect(ofRow: row)
        // `fromRowEdge`: with what the row draws left of the cell (the playhead's pointer).
        let left = fromRowEdge ? 0 : cell.minX - rowFrame.minX
        let region = NSRect(x: left, y: 0, width: cell.maxX - rowFrame.minX - left, height: rowFrame.height)
        rowView.layoutSubtreeIfNeeded()
        let scale = max(1, rowView.window?.backingScaleFactor ?? 2)
        return Pixels(
            rep: try renderView(rowView, scale: scale, background: background), region: region, scale: scale)
    }

    /// `view` drawn into a bitmap on the window's light background (under a clear row).
    private func render(_ view: NSView, scale: CGFloat) throws -> NSBitmapImageRep {
        try renderView(view, scale: scale, background: .white)
    }

    struct Pixels {
        let rep: NSBitmapImageRep
        let region: NSRect
        let scale: CGFloat

        var all: [(x: Int, r: CGFloat, g: CGFloat, b: CGFloat)] {
            var out: [(Int, CGFloat, CGFloat, CGFloat)] = []
            let x0 = Int(region.minX * scale)
            let x1 = min(rep.pixelsWide, Int(region.maxX * scale))
            for y in 0..<rep.pixelsHigh {
                for x in x0..<max(x0, x1) {
                    guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
                    out.append((x - x0, c.redComponent, c.greenComponent, c.blueComponent))
                }
            }
            return out
        }

        /// Pixels clearly unlike the cell's top-left pixel (its background, light or dark).
        func countDifferingFromBackground() -> Int {
            guard let first = all.first else { return 0 }
            return count { r, g, b in abs(r - first.r) + abs(g - first.g) + abs(b - first.b) > 0.6 }
        }

        func count(_ match: (CGFloat, CGFloat, CGFloat) -> Bool) -> Int { all.filter { match($0.r, $0.g, $0.b) }.count }
        /// Pixel columns (0...1 of the cell's width) the matching pixels reach.
        func extent(_ match: (CGFloat, CGFloat, CGFloat) -> Bool) -> ClosedRange<Double>? {
            let xs = all.filter { match($0.r, $0.g, $0.b) }.map(\.x)
            guard let lo = xs.min(), let hi = xs.max() else { return nil }
            let w = Double(region.width * scale)
            return (Double(lo) / w)...(Double(hi + 1) / w)
        }

        /// The Duration cell's fill (0...1 of the cell's width): the matching run from the left along a
        /// pixel row inside the progress box but under the text, so the outline round the whole cell
        /// does not count.
        func fillExtent(_ match: (CGFloat, CGFloat, CGFloat) -> Bool) -> ClosedRange<Double>? {
            let y = rep.pixelsHigh - 1 - Int(4.5 * scale)
            let x0 = Int(region.minX * scale)
            let x1 = min(rep.pixelsWide, Int(region.maxX * scale))
            func matches(_ x: Int) -> Bool {
                guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { return false }
                return match(c.redComponent, c.greenComponent, c.blueComponent)
            }
            guard let lo = (x0..<max(x0, x1)).first(where: matches) else { return nil }
            var hi = lo
            while hi + 1 < x1, matches(hi + 1) { hi += 1 }
            let w = Double(region.width * scale)
            return (Double(lo - x0) / w)...(Double(hi + 1 - x0) / w)
        }
    }

    // Colours as drawn: the system green (running), yellow (paused) and the playhead's grey.
    private static let green: (CGFloat, CGFloat, CGFloat) -> Bool = { r, g, b in g > 0.65 && r < 0.4 && b < 0.55 }
    private static let greenish: (CGFloat, CGFloat, CGFloat) -> Bool = { r, g, b in g - r > 0.08 && g - b > 0.04 }
    private static let yellowish: (CGFloat, CGFloat, CGFloat) -> Bool = { r, g, b in
        r > 0.85 && g > 0.7 && r - b > 0.2 && abs(r - g) < 0.3
    }
    /// The pale yellow of a paused cue's fill over a light background (a quarter of the yellow).
    private static let yellowTint: (CGFloat, CGFloat, CGFloat) -> Bool = { r, g, b in r - b > 0.12 && g - b > 0.08 }
    /// The playhead's pointer on a dark list: white.
    private static let pointerWhite: (CGFloat, CGFloat, CGFloat) -> Bool = { r, g, b in
        r > 0.97 && g > 0.97 && b > 0.97
    }

    private func go(_ rig: Rig) async throws {
        guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await rig.advance()
    }

    func testThePlayheadIsAWhiteTriangleAtTheRowsLeftEdge() async throws {
        let rig = try await timingRig()
        let h = try await harness(rig)
        await assertEventually { rig.store.playheads[TestSnapshots.mainList] == self.ten }
        let one = try darkPixels(h, "status", ten)
        XCTAssertGreaterThan(one.count(Self.pointerWhite), 40, "cue 1 shows the white pointer")
        XCTAssertEqual(one.count(Self.green), 0, "and no green triangle")
        XCTAssertEqual(try darkPixels(h, "status", five).count(Self.pointerWhite), 0, "no other row shows a pointer")
        XCTAssertEqual(try darkPixels(h, "status", memo).count(Self.pointerWhite), 0)
        // From the row's very edge, about ten points wide: a triangle, widest at the edge.
        let reach = try XCTUnwrap(one.extent(Self.pointerWhite))
        XCTAssertEqual(reach.lowerBound, 0, accuracy: 0.02)
        XCTAssertEqual(reach.upperBound * Double(one.region.width), Double(CueRowView.pointerWidth), accuracy: 2)
    }

    func testRunningAndStandingByAtOnce() async throws {
        let rig = try await timingRig()
        let h = try await harness(rig)
        try await go(rig)
        await assertEventually { rig.store.cueStates[self.ten]?.state == .running }
        await assertEventually { rig.store.playheads[TestSnapshots.mainList] == self.five }
        let one = try darkPixels(h, "status", ten)
        XCTAssertGreaterThan(one.count(Self.green), 8, "cue 1 shows a green running triangle")
        XCTAssertEqual(one.count(Self.pointerWhite), 0)
        let two = try darkPixels(h, "status", five)
        XCTAssertGreaterThan(two.count(Self.pointerWhite), 40, "cue 2 shows the pointer")
        XCTAssertEqual(two.count(Self.green), 0)
        let running = try XCTUnwrap(h.cell("status", ten)).images[1]
        let pointer = try XCTUnwrap(h.cell("status", five)).images[0]
        XCTAssertEqual(running.accessibilityLabel(), loc("cue.state.running"))
        XCTAssertEqual(pointer.accessibilityLabel(), loc("cue.playhead"))
    }

    /// On a highlighted row the running mark is drawn in the selection's text colour (white), and the
    /// pointer is drawn over the highlight.
    func testHighlightedRowsDrawTheRunningMarkWhiteAndKeepThePointer() async throws {
        let rig = try await timingRig()
        let h = try await harness(rig)
        try await go(rig)
        await assertEventually { rig.store.cueStates[self.ten]?.state == .running }
        await assertEventually { rig.store.playheads[TestSnapshots.mainList] == self.five }
        XCTAssertGreaterThan(try slotPixels(h, ten, 1, dark: true).count(Self.green), 8, "green while not selected")
        h.spy.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        h.spy.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: true)
        try await rig.advance()
        await assertEventually { rig.store.playheads[TestSnapshots.mainList] == self.five }
        XCTAssertEqual(h.spy.selectedRowIndexes, IndexSet([0, 1]))
        emphasize(h)
        let running = try slotPixels(h, ten, 1, dark: true)
        XCTAssertEqual(running.count(Self.green), 0, "the running mark is not green on the highlight")
        XCTAssertGreaterThan(running.count(Self.pointerWhite), 8, "it is white there")
        XCTAssertGreaterThan(
            try darkPixels(h, "status", five).count(Self.pointerWhite), 40, "the pointer is drawn over the highlight")
    }

    // MARK: The first column's slots and the column headers

    private static let red: (CGFloat, CGFloat, CGFloat) -> Bool = { r, g, b in r > 0.75 && g < 0.45 && b < 0.45 }

    /// The Demo show on the real engine, its group open: Intro, its Fade, the group Act One and in it
    /// Door slam, Rain (flagged) and Radio (its file is missing, so it is broken).
    private func demo() async throws -> H {
        let rig = try await Rig.open()
        let h = try await harness(rig)
        if let group = h.vc.node(H.group) { h.spy.expandItem(group) }
        await assertEventually("Radio is broken") { h.vc.displayState(H.radio).state == .broken }
        await assertEventually("the playhead is on Intro") { rig.store.playheads[TestSnapshots.mainList] == H.intro }
        window?.layoutIfNeeded()
        return h
    }

    /// The selection drawn as in a focused window (a test process is not the active app).
    private func emphasize(_ h: H) {
        for row in h.spy.selectedRowIndexes { h.spy.rowView(atRow: row, makeIfNecessary: true)?.isEmphasized = true }
    }

    /// Where image `i` of `id`'s first-column cell is drawn, in the list's coordinates; nil while hidden.
    private func mark(_ h: H, _ id: ModelID, _ i: Int) throws -> NSRect? {
        let cell = try XCTUnwrap(h.cell("status", id), "\(id) has a row")
        cell.superview?.layoutSubtreeIfNeeded()
        cell.layoutSubtreeIfNeeded()
        let view = cell.images[i]
        guard !view.isHidden, view.image != nil, view.superview === cell else { return nil }
        return view.convert(view.bounds, to: h.spy)
    }

    /// The pixels `id`'s row draws where image `i` of its first-column cell is.
    private func slotPixels(_ h: H, _ id: ModelID, _ i: Int, dark: Bool) throws -> Pixels {
        h.spy.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let rowView = try XCTUnwrap(h.spy.rowView(atRow: h.spy.row(forItem: h.vc.node(id)), makeIfNecessary: true))
        rowView.layoutSubtreeIfNeeded()
        let view = try XCTUnwrap(h.cell("status", id)).images[i]
        let frame = view.convert(view.bounds, to: rowView)
        let scale = max(1, rowView.window?.backingScaleFactor ?? 2)
        let rep = try renderView(rowView, scale: scale, background: dark ? .black : .white)
        return Pixels(
            rep: rep, region: NSRect(x: frame.minX, y: 0, width: frame.width, height: rowView.bounds.height),
            scale: scale)
    }

    private func column(_ h: H, _ id: String) throws -> NSTableColumn {
        try XCTUnwrap(h.spy.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier(id)), id)
    }

    private func headerRect(_ h: H, _ id: String) -> NSRect {
        h.spy.headerView?.headerRect(ofColumn: h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier(id)))
            ?? .zero
    }

    /// The list's header as drawn, at the window's scale.
    private func headerPixels(_ h: H) throws -> NSBitmapImageRep {
        let header = try XCTUnwrap(h.spy.headerView)
        let rep = try XCTUnwrap(header.bitmapImageRepForCachingDisplay(in: header.bounds))
        header.cacheDisplay(in: header.bounds, to: rep)
        return rep
    }

    /// The header's drawn pixels from `x` for `width` points (header coordinates), as a comparable list.
    private func headerSpan(_ h: H, from x: CGFloat, width: CGFloat) throws -> [UInt32] {
        let rep = try headerPixels(h)
        let scale = CGFloat(rep.pixelsWide) / max(1, rep.size.width)
        var out: [UInt32] = []
        for px in Int(x * scale)..<min(rep.pixelsWide, Int((x + width) * scale)) {
            for py in 0..<rep.pixelsHigh {
                guard let c = rep.colorAt(x: px, y: py)?.usingColorSpace(.sRGB) else { continue }
                out.append(
                    UInt32(c.redComponent * 255) << 16 | UInt32(c.greenComponent * 255) << 8
                        | UInt32(c.blueComponent * 255))
            }
        }
        return out
    }

    /// A press on the list's header at `x` (header coordinates) through the header view's own mouse
    /// handling, with real events: `during` runs while the button is down, then the mouse moves to each
    /// of `drag` and comes up at the last.
    private func pressHeader(_ h: H, at x: CGFloat, drag: [CGFloat] = [], during: @escaping () -> Void = {}) throws {
        let header = try XCTUnwrap(h.spy.headerView)
        let window = try XCTUnwrap(header.window)
        func event(_ type: NSEvent.EventType, _ x: CGFloat) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: header.convert(NSPoint(x: x, y: header.bounds.midY), to: nil),
                    modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        let down = try event(.leftMouseDown, x)
        nonisolated(unsafe) let rest =
            try drag.map { try event(.leftMouseDragged, $0) } + [event(.leftMouseUp, drag.last ?? x)]
        nonisolated(unsafe) let work = during
        nonisolated(unsafe) let tracked = Counter()
        RunLoop.main.perform(inModes: [.eventTracking]) {
            MainActor.assumeIsolated {
                work()
                tracked.count += 1
                for e in rest { NSApp.postEvent(e, atStart: false) }
            }
        }
        header.mouseDown(with: down)
        XCTAssertEqual(tracked.count, 1, "the header tracked the press")
    }

    /// Flow (#696): rows with a status icon, with and without the playhead on them: every status icon is at
    /// the same x; the playhead sits in its own room at the row's left edge and moves nothing.
    func testRowsWithAndWithoutThePlayheadDrawEveryStatusIconAtTheSameX() async throws {
        let h = try await demo()
        let rows = h.visibleIDs()
        let types = try rows.map { try XCTUnwrap(try mark(h, $0, 4), "\($0) shows its type").minX }
        guard case .success = await h.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await h.rig.advance(0.5)
        await assertEventually { h.store.cueStates[H.intro]?.state == .running }
        h.vc.selectAsUser([H.radio])
        await assertEventually { h.store.playheads[TestSnapshots.mainList] == H.radio }
        try await h.rig.advance()
        let running = try XCTUnwrap(try mark(h, H.intro, 1), "Intro shows running, no playhead")
        let broken = try XCTUnwrap(try mark(h, H.radio, 1), "Radio shows broken, with the playhead")
        XCTAssertEqual(running.minX, broken.minX, "the status icons line up")
        XCTAssertEqual(try XCTUnwrap(try mark(h, H.radio, 0)).width, CueCell.statusSlots[0].width)
        for (id, x) in zip(rows, types) {
            XCTAssertEqual(try XCTUnwrap(try mark(h, id, 4)).minX, x, "\(id)'s type icon did not move")
        }
        // The pointer is drawn from the row's edge and ends before the status icon. A focused selection
        // draws its marks white, as the pointer is, so the pixels are read with the row not selected.
        h.spy.deselectAll(nil)
        XCTAssertEqual(h.store.playheads[TestSnapshots.mainList], H.radio, "the playhead stays")
        let pointer = try darkPixels(h, "status", H.radio)
        let reach = try XCTUnwrap(pointer.extent(Self.pointerWhite), "the pointer is drawn")
        let rowX = h.spy.rect(ofRow: h.spy.row(forItem: h.vc.node(H.radio))).minX
        XCTAssertLessThanOrEqual(reach.upperBound * Double(pointer.region.width), Double(broken.minX - rowX))
        XCTAssertEqual(try darkPixels(h, "status", H.intro).count(Self.pointerWhite), 0, "Intro has no pointer")
    }

    /// Flow (#696): the same for rows inside groups (indented), a closed group around the playhead (no playhead
    /// mark there since #698), and a row with both the playhead and a flag.
    func testIndentedRowsAClosedGroupAndAFlaggedPlayheadRowKeepTheSameSlots() async throws {
        let h = try await demo()
        let introType = try XCTUnwrap(try mark(h, H.intro, 4))
        h.vc.selectAsUser([H.rain])
        await assertEventually { h.store.playheads[TestSnapshots.mainList] == H.rain }
        try await h.rig.advance()
        let flag = try XCTUnwrap(try mark(h, H.rain, 3), "Rain shows its flag with the playhead on it")
        XCTAssertNotNil(try mark(h, H.rain, 0), "and the playhead's slot")
        XCTAssertEqual(try XCTUnwrap(try mark(h, H.rain, 4)).minX, introType.minX, "an indented row's type icon")
        let radioCell = h.spy.frameOfCell(atColumn: 0, row: h.spy.row(forItem: h.vc.node(H.radio))).minX
        XCTAssertEqual(
            try XCTUnwrap(try mark(h, H.radio, 1)).minX, radioCell + CueCell.statusSlots[1].x,
            "an indented row's status icon is in the status slot")
        let nameX = { (id: ModelID) -> CGFloat in
            h.spy.frameOfCell(
                atColumn: h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier("name")),
                row: h.spy.row(forItem: h.vc.node(id))
            ).minX
        }
        XCTAssertGreaterThan(nameX(H.rain), nameX(H.intro), "the child row is indented (in the Name column)")
        // Closed, the group shows nothing in the playhead's room and the hollow flag in the flag's.
        h.spy.collapseItem(try XCTUnwrap(h.vc.node(H.group)))
        await assertEventually { (try? self.mark(h, H.group, 3)) != nil }
        XCTAssertNil(try mark(h, H.group, 0), "no playhead mark on the closed group")
        XCTAssertEqual(try XCTUnwrap(try mark(h, H.group, 3)).minX, flag.minX, "the hollow flag lines up")
        XCTAssertEqual(try XCTUnwrap(try mark(h, H.group, 4)).minX, introType.minX, "the group's type icon")
    }

    /// The flag shares one slot with the preview mark, as QLab shows a flag in its status area: a flagged cue
    /// being previewed shows the preview mark there, and its flag again once the preview ends.
    func testAFlagGivesWayToAPreviewInItsSharedSlotAndComesBack() async throws {
        let h = try await demo()
        let flag = try XCTUnwrap(try mark(h, H.rain, 3), "Rain's flag")
        guard case .success = await h.store.transport(.preview(cue: H.rain)) else { return XCTFail("preview") }
        try await h.rig.advance(0.2)
        await assertEventually { h.store.previewing.contains(H.rain) }
        let preview = try XCTUnwrap(try mark(h, H.rain, 2), "the preview mark")
        XCTAssertEqual(preview, flag, "in the flag's place")
        XCTAssertNil(try mark(h, H.rain, 3), "the flag gives way")
        let shown = try XCTUnwrap(h.cell("status", H.rain)).images[2]
        let both = String(format: loc("cue.markWithFlag"), loc("cue.previewing"), loc("cue.flagged"))
        XCTAssertEqual(shown.accessibilityLabel(), both, "the preview mark names the flag it hides")
        XCTAssertEqual(shown.toolTip, both)
        guard case .success = await h.store.transport(.stopPreview(cue: H.rain)) else { return XCTFail("stop") }
        try await h.rig.advance(0.2)
        await assertEventually { !h.store.previewing.contains(H.rain) }
        XCTAssertNil(try mark(h, H.rain, 2))
        XCTAssertEqual(try mark(h, H.rain, 3), flag, "the flag is back")
    }

    /// Flow (#696): a selected row's status icon is drawn in the selection's text colour (white for broken),
    /// and in its state colour when not selected.
    func testASelectedRowsStatusIconIsDrawnInTheSelectionColourAndInItsStateColourOtherwise() async throws {
        let h = try await demo()
        for dark in [true, false] {
            h.vc.selectAsUser([H.intro])
            await assertEventually { h.vc.selectedIDs() == [H.intro] }
            let resting = try slotPixels(h, H.radio, 1, dark: dark)
            XCTAssertGreaterThan(resting.count(Self.red), 8, "broken is red when not selected (dark \(dark))")
            h.vc.selectAsUser([H.radio])
            await assertEventually { h.vc.selectedIDs() == [H.radio] }
            emphasize(h)
            let selected = try slotPixels(h, H.radio, 1, dark: dark)
            XCTAssertEqual(selected.count(Self.red), 0, "no red on the selection (dark \(dark))")
            XCTAssertGreaterThan(selected.count(Self.pointerWhite), 8, "white on the selection (dark \(dark))")
        }
    }

    private func drawnMark(_ h: H, _ id: ModelID, _ i: Int) throws -> (icon: Icon, colour: NSColor)? {
        try XCTUnwrap(h.cell("status", id), "\(id) has a row").drawnMark(i)
    }

    /// Flow (#698): a broken cue's status mark is the red X; the warning triangle is for warnings only.
    func testABrokenCuesStatusMarkIsTheRedXAndTheTriangleIsForWarningsOnly() async throws {
        let h = try await demo()
        let broken = try XCTUnwrap(try drawnMark(h, H.radio, 1), "Radio shows its broken mark")
        XCTAssertEqual(broken.icon, .stateBroken)
        XCTAssertEqual(broken.colour, .systemRed)
        XCTAssertEqual(Icon.stateBroken.drawing, "state-broken")
        XCTAssertEqual(try XCTUnwrap(h.cell("status", H.radio)).images[1].accessibilityLabel(), loc("cue.state.broken"))
        for state in WireCueState.allCases {
            XCTAssertNotEqual(CueStateStyle.style(for: state).icon, .warningMarker, "\(state) is not a warning")
        }
    }

    /// Flow (#698): the approved state colours (running and fading green, stopping white; paused, loaded yellow; broken
    /// red; flagged orange; preview blue), and a selected row's marks in the selection's text colour.
    func testStateColoursAsApprovedAndASelectedRowsMarksTakeTheSelectionsTextColour() async throws {
        let colours: [WireCueState: NSColor] = [
            .loaded: MarkColour.caution, .preWaiting: .systemGreen, .running: .systemGreen, .paused: MarkColour.caution,
            .postWaiting: .systemGreen, .fading: .systemGreen, .stopping: MarkColour.stopping, .broken: .systemRed,
        ]
        for (state, colour) in colours { XCTAssertEqual(CueStateStyle.style(for: state).tint, colour, "\(state)") }
        let h = try await demo()
        XCTAssertEqual(try drawnMark(h, H.rain, 3)?.icon, .flagged)
        XCTAssertEqual(try drawnMark(h, H.rain, 3)?.colour, .systemOrange, "flagged is orange")
        guard case .success = await h.store.transport(.preview(cue: H.rain)) else { return XCTFail("preview") }
        try await h.rig.advance(0.2)
        await assertEventually { (try? self.drawnMark(h, H.rain, 2))?.icon == .preview }
        XCTAssertEqual(try drawnMark(h, H.rain, 2)?.colour, .systemBlue, "preview is blue")
        guard case .success = await h.store.transport(.stopPreview(cue: H.rain)) else { return XCTFail("stop") }
        // Output-overridden is red: a Network cue while the engine's network switch is off.
        let patch = CueEditor.defaultNetworkPatch(id: ModelID(UUID().uuidString.lowercased()))
        guard case .success = await h.store.send(command: .addNetworkPatch(patch, index: 0)) else {
            return XCTFail("network patch")
        }
        let net = try await add(.network, h.rig)
        guard let engine = h.rig.realEngine,
            case .success = await engine.request(.setOutputOverrides(networkDisabled: true))
        else { return XCTFail("override") }
        await assertEventually {
            try? await h.rig.advance(0.3)
            return (try? self.drawnMark(h, net, 2))?.icon == .outputOverridden
        }
        XCTAssertEqual(try drawnMark(h, net, 2)?.colour, .systemRed, "output-overridden is red")
        // A broken cue is red in the Warnings list, as on its list row: the mark drawn on Radio's row.
        let page = WarningsPageController(store: h.store)
        page.show(WarningRows.make(store: h.store))
        page.window?.contentView?.layoutSubtreeIfNeeded()
        let warning = try XCTUnwrap(page.rows.firstIndex { $0.cue == H.radio }, "Radio is in the Warnings list")
        let cell = try XCTUnwrap(
            page.table.view(atColumn: 0, row: warning, makeIfNecessary: true) as? WarningCell)
        let marker = try XCTUnwrap(cell.subviews.compactMap { $0 as? NSImageView }.first, "the row has its mark")
        XCTAssertFalse(marker.isHidden)
        XCTAssertNotNil(marker.image)
        XCTAssertEqual(marker.contentTintColor, .systemRed, "a broken cue is red")
        guard case .success = await h.store.transport(.start(cue: H.intro)) else { return XCTFail("start") }
        try await h.rig.advance(0.2)
        await assertEventually { (try? self.drawnMark(h, H.intro, 1))?.icon == .stateRunning }
        XCTAssertEqual(try drawnMark(h, H.intro, 1)?.colour, .systemGreen, "running is green")
        guard case .success = await h.store.transport(.pause(cue: H.intro)) else { return XCTFail("pause") }
        try await h.rig.advance(0.1)
        await assertEventually { (try? self.drawnMark(h, H.intro, 1))?.icon == .statePaused }
        XCTAssertEqual(try drawnMark(h, H.intro, 1)?.colour, MarkColour.caution, "paused is yellow")
        XCTAssertEqual(
            h.cell("duration", H.intro)?.progress.progress?.colour, MarkColour.caution, "its time bar the same yellow")
        // Selected and focused: every mark of the row in the selection's text colour; back when deselected.
        h.vc.selectAsUser([H.intro])
        await assertEventually { h.vc.selectedIDs() == [H.intro] }
        emphasize(h)
        XCTAssertEqual(try drawnMark(h, H.intro, 1)?.colour, .alternateSelectedControlTextColor)
        h.vc.selectAsUser([H.radio])
        await assertEventually { h.vc.selectedIDs() == [H.radio] }
        emphasize(h)
        XCTAssertEqual(try drawnMark(h, H.radio, 1)?.colour, .alternateSelectedControlTextColor)
        XCTAssertEqual(try drawnMark(h, H.intro, 1)?.colour, MarkColour.caution, "paused again once not selected")
    }

    /// Flow (#698): a cue in its pre-wait shows the running mark (QLab has no mark for a wait); its label still
    /// says it is waiting.
    func testACueInItsPreWaitShowsTheRunningMark() async throws {
        let h = try await demo()
        guard case .success = await h.store.send(command: .setProperty(H.intro, .preWait(5))) else {
            return XCTFail("pre-wait")
        }
        guard case .success = await h.store.transport(.start(cue: H.intro)) else { return XCTFail("start") }
        try await h.rig.advance(0.5)
        await assertEventually { h.store.cueStates[H.intro]?.state == .preWaiting }
        let mark = try XCTUnwrap(try drawnMark(h, H.intro, 1), "a waiting cue shows a mark")
        XCTAssertEqual(mark.icon, .stateRunning)
        XCTAssertEqual(mark.colour, .systemGreen)
        XCTAssertEqual(
            try XCTUnwrap(h.cell("status", H.intro)).images[1].accessibilityLabel(), loc("cue.state.preWaiting"))
    }

    /// Flow (#698): the time columns' header toggles use the right chevron while counting up and the left one
    /// while counting down, and a click on the header turns it.
    func testTheTimeColumnsHeaderTogglesUseTheRightAndLeftChevrons() async throws {
        let h = try await demo()
        let cell = try XCTUnwrap(try column(h, "duration").headerCell as? TimeHeaderCell)
        XCTAssertEqual(cell.shown, .full)
        XCTAssertEqual(TimeHeaderCell.icon(cell.shown).drawing, "time-toggle", "right: counting up")
        try pressHeader(h, at: headerRect(h, "duration").midX)
        XCTAssertEqual(cell.shown, .remaining)
        XCTAssertEqual(TimeHeaderCell.icon(cell.shown).drawing, "time-toggle-up", "left: counting down")
    }

    /// Flow (workspace layout): the time columns' headers carry a bold chevron right beside the title, and the
    /// continue column's header has a mark of its own.
    func testTheTimeHeadersHaveBoldChevronsBesideTheTitleAndTheContinueHeaderHasAMark() async throws {
        let h = try await demo()
        h.spy.appearance = NSAppearance(named: .darkAqua)
        let rep = try headerPixels(h)
        let scale = CGFloat(rep.pixelsWide) / max(1, rep.size.width)
        for id in ["preWait", "duration", "postWait"] {
            let rect = headerRect(h, id)
            let cell = try XCTUnwrap(try column(h, id).headerCell as? TimeHeaderCell)
            let titleEnd = rect.minX + 4 + cell.attributedStringValue.size().width
            let chevron = NSRect(x: titleEnd + 1, y: 0, width: 11, height: rect.height)
            let pixels = Pixels(rep: rep, region: chevron, scale: scale)
            XCTAssertGreaterThan(pixels.countDifferingFromBackground(), 10, "\(id): a chevron right after the title")
            XCTAssertGreaterThan(
                pixels.count { r, g, b in r > 0.85 && g > 0.85 && b > 0.85 }, 6,
                "\(id): bold, in the title's own colour")
        }
        let mark = Pixels(rep: rep, region: headerRect(h, "continue"), scale: scale)
        XCTAssertGreaterThan(mark.countDifferingFromBackground(), 10, "the continue column's header has a mark")
        XCTAssertEqual(try column(h, "continue").headerCell.stringValue, "", "and no title")
    }

    /// Flow (workspace layout): a loaded cue's mark is a solid disc; a zero wait is dimmed and a zero
    /// duration is not.
    func testTheLoadedMarkIsASolidDiscAndZeroWaitsAreDimmed() async throws {
        let image = Icon.stateLoaded.image("Loaded", compact: true)
        let rect = NSRect(origin: .zero, size: NSSize(width: 16, height: 16))
        let rep = try XCTUnwrap(
            NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: 16, pixelsHigh: 16, bitsPerSample: 8, samplesPerPixel: 4,
                hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        image.draw(in: rect)
        NSGraphicsContext.restoreGraphicsState()
        for x in [8, 11, 12] {
            XCTAssertGreaterThan(
                rep.colorAt(x: x, y: 8)?.alphaComponent ?? 0, 0.5, "pixel \(x) across the disc is drawn")
        }
        let h = try await demo()
        XCTAssertEqual(try XCTUnwrap(h.cell("preWait", H.intro)).label.textColor, .secondaryLabelColor)
        XCTAssertEqual(try XCTUnwrap(h.cell("duration", H.intro)).label.textColor, .labelColor)
    }

    /// Flow (#696): at the least column width, light and dark, Show Mode: nothing in the first column is
    /// clipped and nothing overlaps the Number column.
    func testAtTheLeastWidthLightDarkAndShowModeTheFirstColumnIsWholeAndClearOfTheNumberColumn() async throws {
        let h = try await demo()
        h.vc.selectAsUser([H.rain])
        await assertEventually { h.store.playheads[TestSnapshots.mainList] == H.rain }
        window?.setContentSize(NSSize(width: 300, height: 400))
        window?.layoutIfNeeded()
        for (dark, locked) in [(true, false), (false, false), (true, true), (false, true)] {
            h.spy.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            h.vc.isEditLocked = locked
            XCTAssertEqual(try column(h, "status").width, CueCell.statusWidth)
            for id in h.visibleIDs() {
                let row = h.spy.row(forItem: h.vc.node(id))
                let cell = h.spy.frameOfCell(atColumn: 0, row: row)
                let number = h.spy.frameOfCell(atColumn: h.spy.column(withIdentifier: .init("number")), row: row)
                for i in CueCell.statusSlots.map(\.image) {
                    guard let frame = try mark(h, id, i) else { continue }
                    XCTAssertGreaterThanOrEqual(frame.minX, cell.minX, "\(id) image \(i) starts in its column")
                    XCTAssertLessThanOrEqual(frame.maxX, cell.maxX, "\(id) image \(i) is whole in its column")
                    XCTAssertLessThan(frame.maxX, number.minX, "\(id) image \(i) is clear of Number")
                }
                let label = try XCTUnwrap(h.cell("number", id)).label
                if !label.isHidden {
                    XCTAssertGreaterThanOrEqual(label.convert(label.bounds, to: h.spy).minX, cell.maxX, "\(id)")
                }
            }
        }
    }

    /// Flow (#696): the cue-type icon has no column of its own: it is drawn in the first column, to the
    /// right of the status icon's slot, at the same x in every row.
    func testTheCueTypeIconIsInTheFirstColumnRightOfTheStatusSlotAtTheSameXInEveryRow() async throws {
        let h = try await demo()
        XCTAssertEqual(h.spy.column(withIdentifier: NSUserInterfaceItemIdentifier("type")), -1, "no type column")
        XCTAssertEqual(h.spy.tableColumns.first?.identifier.rawValue, "status")
        var xs: Set<CGFloat> = []
        for id in h.visibleIDs() {
            let kind = try XCTUnwrap(h.vc.node(id)).cue.raw["kind"]
            let style = try XCTUnwrap(CueKindStyle.typeStyle(kind: kind))
            let type = try XCTUnwrap(h.cell("status", id)).images[4]
            XCTAssertEqual(type.accessibilityLabel(), style.label)
            let frame = try XCTUnwrap(try mark(h, id, 4), "\(id) shows its type")
            let state = try XCTUnwrap(h.cell("status", id)).images[1]
            XCTAssertGreaterThanOrEqual(
                frame.minX, state.convert(state.bounds, to: h.spy).maxX, "right of the status slot")
            xs.insert(frame.minX)
            XCTAssertGreaterThan(try slotPixels(h, id, 4, dark: false).countDifferingFromBackground(), 8, "drawn")
        }
        XCTAssertEqual(xs.count, 1, "every row's type icon at one x: \(xs)")
        // The Name cell shows only the name.
        let name = try XCTUnwrap(h.cell("name", H.intro))
        XCTAssertTrue(name.images.allSatisfy(\.isHidden))
        XCTAssertEqual(name.label.stringValue, "Intro")
    }

    /// Flow (#696): the first column cannot be resized by the user; its width is fixed.
    func testTheFirstColumnCannotBeResized() async throws {
        let h = try await demo()
        let edge = headerRect(h, "status").maxX - 1
        try pressHeader(h, at: edge, drag: [edge + 30, edge + 60])
        XCTAssertEqual(try column(h, "status").width, CueCell.statusWidth, "dragged wider")
        try pressHeader(h, at: edge, drag: [edge - 30, edge - 60])
        XCTAssertEqual(try column(h, "status").width, CueCell.statusWidth, "dragged narrower")
    }

    /// Flow (#696): no column can be made narrower than its header's text needs; the header never truncates.
    func testNoColumnCanBeMadeNarrowerThanItsHeadersText() async throws {
        let h = try await demo()
        for id in ["number", "target", "preWait", "duration", "postWait"] {
            let col = try column(h, id)
            // The title as drawn in a wide column: the part that must stay the same when it is narrowest.
            col.width = 300
            window?.layoutIfNeeded()
            let text = col.headerCell.cellSize.width - (col.headerCell is TimeHeaderCell ? 16 : 2)
            let wide = try headerSpan(h, from: headerRect(h, id).minX, width: text)
            let edge = headerRect(h, id).maxX - 1
            try pressHeader(h, at: edge, drag: [edge - 150, edge - 400])
            window?.layoutIfNeeded()
            XCTAssertEqual(col.width, col.minWidth, "\(id) stops at its least width")
            XCTAssertLessThan(col.width, 300, "\(id) was made narrower")
            XCTAssertEqual(
                try headerSpan(h, from: headerRect(h, id).minX, width: text), wide, "\(id)'s title is drawn whole")
        }
        // The Name column follows the window, never below its title's width.
        let name = try column(h, "name")
        window?.setContentSize(NSSize(width: 300, height: 400))
        window?.layoutIfNeeded()
        XCTAssertEqual(name.width, name.minWidth, accuracy: 1)
        XCTAssertGreaterThanOrEqual(name.minWidth, name.headerCell.cellSize.width)
    }

    /// Flows (#695, #696): dragging a header's edge still resizes the column.
    func testDraggingAHeaderEdgeStillResizesTheColumn() async throws {
        let h = try await demo()
        let col = try column(h, "target")
        let was = col.width
        let edge = headerRect(h, "target").maxX - 1
        try pressHeader(h, at: edge, drag: [edge + 15, edge + 30])
        XCTAssertEqual(col.width, was + 30, accuracy: 3, "the column follows the drag")
    }

    /// Flows (#695, #696): columns cannot be reordered by dragging a header (QLab only resizes them).
    func testColumnsCannotBeReorderedByDraggingAHeader() async throws {
        let h = try await demo()
        let order = h.spy.tableColumns.map(\.identifier.rawValue)
        let from = headerRect(h, "number").midX
        let to = headerRect(h, "target").midX
        try pressHeader(h, at: from, drag: [from + 20, (from + to) / 2, to])
        XCTAssertEqual(h.spy.tableColumns.map(\.identifier.rawValue), order, "Number dragged onto Target")
        let time = headerRect(h, "duration").midX
        try pressHeader(h, at: time, drag: [time - 40, headerRect(h, "name").midX])
        XCTAssertEqual(h.spy.tableColumns.map(\.identifier.rawValue), order, "Duration dragged onto Name")
    }

    /// Flow (#695): mouse down on a header that has no action draws it exactly as before the press: no
    /// highlight, no bold. Nothing else changes.
    func testMouseDownOnAHeaderWithNoActionDrawsItExactlyAsBefore() async throws {
        let h = try await demo()
        let selected = h.vc.selectedIDs()
        let shown = h.vc.timeShown
        for id in ["status", "number", "name", "target", "continue"] {
            let before = try headerSpan(h, from: 0, width: h.spy.headerView?.bounds.width ?? 0)
            var during: [UInt32] = []
            try pressHeader(h, at: headerRect(h, id).midX) {
                during = (try? self.headerSpan(h, from: 0, width: h.spy.headerView?.bounds.width ?? 0)) ?? []
            }
            XCTAssertFalse(during.isEmpty)
            XCTAssertEqual(during, before, "\(id): drawn as before while pressed")
            XCTAssertEqual(
                try headerSpan(h, from: 0, width: h.spy.headerView?.bounds.width ?? 0), before, "\(id) after")
        }
        XCTAssertEqual(h.vc.selectedIDs(), selected)
        XCTAssertEqual(h.vc.timeShown, shown)
    }

    /// Flow (#695): a header that has an action (a time column's switch between the time gone and the time
    /// left) still works, and draws nothing pressed while the mouse is down; only its chevron changes.
    func testATimeHeaderStillSwitchesAndShowsNoPressedLook() async throws {
        let h = try await demo()
        let rect = headerRect(h, "duration")
        let title = try column(h, "duration").headerCell.cellSize.width - 16
        let before = try headerSpan(h, from: rect.minX, width: rect.width)
        let titleBefore = try headerSpan(h, from: rect.minX, width: title)
        var during: [UInt32] = []
        try pressHeader(h, at: rect.midX) {
            during = (try? self.headerSpan(h, from: rect.minX, width: rect.width)) ?? []
        }
        XCTAssertEqual(during, before, "not drawn pressed")
        XCTAssertEqual(h.vc.timeShown["duration"], .remaining, "the click switched the column")
        XCTAssertEqual((try column(h, "duration").headerCell as? TimeHeaderCell)?.shown, .remaining)
        XCTAssertNotEqual(try headerSpan(h, from: rect.minX, width: rect.width), before, "its chevron turned")
        XCTAssertEqual(try headerSpan(h, from: rect.minX, width: title), titleBefore, "the title is drawn as before")
        try pressHeader(h, at: rect.midX)
        XCTAssertEqual(h.vc.timeShown["duration"], .full)
        XCTAssertEqual(try headerSpan(h, from: rect.minX, width: rect.width), before, "back as it was")
    }

    /// Flow (#695): the same in light and dark.
    func testHeadersDrawTheSameWhenPressedInLightAndDark() async throws {
        let h = try await demo()
        for name in [NSAppearance.Name.aqua, .darkAqua] {
            window?.appearance = NSAppearance(named: name)
            h.spy.headerView?.appearance = NSAppearance(named: name)
            for id in ["number", "duration"] {
                let rect = headerRect(h, id)
                let before = try headerSpan(h, from: rect.minX, width: rect.width)
                var during: [UInt32] = []
                try pressHeader(h, at: rect.midX) {
                    during = (try? self.headerSpan(h, from: rect.minX, width: rect.width)) ?? []
                }
                XCTAssertEqual(during, before, "\(id) in \(name.rawValue)")
            }
        }
    }

    /// The cell's middle 18 points, where its button is.
    private func middle(_ p: Pixels) -> Pixels {
        let region = NSRect(x: p.region.midX - 9, y: 0, width: 18, height: p.region.height)
        return Pixels(rep: p.rep, region: region, scale: p.scale)
    }

    private func drawnMask(_ p: Pixels) -> [Bool] { p.all.map { Self.drawn($0.r, $0.g, $0.b) } }

    /// `view` of `wc` in a window of its own, so a click can be hit-tested through the window and it draws.
    @discardableResult
    private func show(_ view: NSView) -> NSWindow {
        let w = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1000, height: 400), styleMask: [.titled, .resizable],
            backing: .buffered, defer: false)
        w.isReleasedWhenClosed = false
        w.appearance = NSAppearance(named: .aqua)  // the pixel checks assume dark icons on a light row
        w.contentView = view
        w.makeKeyAndOrderFront(nil)
        w.layoutIfNeeded()
        window = w
        return w
    }

    /// A click on `button`: the middle of it must reach it through the window's hit test, then it is
    /// pressed. A synthetic press through `window.sendEvent` is not used: when the app is not active (CI),
    /// the press only brings the window forward and the button never fires.
    private func click(_ button: NSButton) throws {
        let window = try XCTUnwrap(button.window)
        let point = button.convert(NSPoint(x: button.bounds.midX, y: button.bounds.midY), to: nil)
        XCTAssertTrue(window.contentView?.hitTest(point) === button, "the click would land elsewhere")
        XCTAssertTrue(button.isEnabled)
        button.performClick(nil)
    }

    private static let drawn: (CGFloat, CGFloat, CGFloat) -> Bool = { r, g, b in r + g + b < 2.2 }

    /// The Demo show plus an Audio cue with no file, added through the store.
    private func targetRig() async throws -> (Rig, ModelID) {
        let rig = try await Rig.open()
        return (rig, try await add(.audio, rig))
    }

    /// Adds a new cue of `kind`, as the toolbar makes it with nothing selected, through the store.
    private func add(_ kind: NewCueKind, _ rig: Rig) async throws -> ModelID {
        let id = ModelID(UUID().uuidString.lowercased())
        let model = rig.store.model
        let cue = try XCTUnwrap(
            kind.cueJSON(id: id, patch: model?.patches.first, networkPatch: model?.networkPatches.first))
        let added = await rig.store.send(command: .addCue(cue, list: TestSnapshots.mainList, parent: nil, index: 0))
        guard case .success = added else { throw TestEngineError.notConnected }
        return id
    }

    /// The Target cell of `id` in a window controller's cue list.
    private func targetCell(_ wc: WorkspaceWindowController, _ id: ModelID) -> CueCell? {
        let o = wc.cueList.outlineView
        let col = o.column(withIdentifier: NSUserInterfaceItemIdentifier("target"))
        return o.view(atColumn: col, row: o.row(forItem: wc.cueList.node(id)), makeIfNecessary: true) as? CueCell
    }

    private func cellPixels(_ wc: WorkspaceWindowController, _ id: ModelID) throws -> Pixels {
        try pixels(wc.cueList.outlineView, "target", item: wc.cueList.node(id))
    }

    /// `button` as drawn, and a new button of the same shape beside it (so in the same window state)
    /// showing `icon`, as drawn.
    private func drawnGlyphs(_ button: NSButton, _ icon: Icon, label: String) throws -> (shown: Pixels, icon: Pixels) {
        let reference = NSButton(title: button.title, target: nil, action: nil)
        reference.frame = button.frame
        button.superview?.addSubview(reference)
        defer { reference.removeFromSuperview() }
        reference.isBordered = button.isBordered
        reference.bezelStyle = button.bezelStyle
        reference.imagePosition = button.imagePosition
        reference.imageScaling = button.imageScaling
        reference.image = icon.image(label, compact: true)
        let scale = max(1, button.window?.backingScaleFactor ?? 2)
        func drawn(_ view: NSButton) throws -> Pixels {
            Pixels(rep: try render(view, scale: scale), region: view.bounds, scale: scale)
        }
        return (try drawn(button), try drawn(reference))
    }

    func testTargetColumnForAFileCue() async throws {
        let (rig, empty) = try await targetRig()
        let memo = try await add(.memo, rig)
        let h = try await harness(rig)
        await assertEventually { h.vc.node(empty) != nil && h.vc.node(memo) != nil }
        let file = try XCTUnwrap(h.cell("target", H.intro))
        let none = try XCTUnwrap(h.cell("target", empty))
        for cell in [file, none] {
            XCTAssertFalse(cell.chooseButton.isHidden)
            XCTAssertEqual(cell.chooseButton.accessibilityLabel(), loc("inspector.target.choose"))
            XCTAssertEqual(cell.label.stringValue, "", "no file name")
            XCTAssertTrue(cell.images[0].isHidden)
        }
        // The same glyph is drawn with and without a file, and nothing else.
        let f = try pixels(h, "target", H.intro)
        XCTAssertGreaterThan(middle(f).count(Self.drawn), 8, "the glyph is drawn")
        XCTAssertGreaterThan(try pixels(h, "target", empty).count(Self.drawn), 8, "with no file too")
        // The same row without its file: a row's background shifts the glyph's edge pixels.
        _ = await rig.store.send(command: .setProperty(H.intro, .media(nil)))
        await assertEventually { (h.store.model?.cue(H.intro)?.raw["kind"]?["media"]?.stringValue ?? "").isEmpty }
        XCTAssertEqual(drawnMask(f), drawnMask(try pixels(h, "target", H.intro)), "the same glyph")
        XCTAssertEqual(f.count(Self.drawn), middle(f).count(Self.drawn), "centred, and all the cell holds")
        XCTAssertEqual(f.region.width, 42, accuracy: 1, "the column's default width")
        XCTAssertNotEqual(Icon.targetFile.drawing, Icon.fieldChoose.drawing)
        // Cues that take no target: nothing.
        for id in [H.group, memo] {
            let cell = try XCTUnwrap(h.cell("target", id))
            XCTAssertTrue(cell.chooseButton.isHidden)
            XCTAssertTrue(cell.images[0].isHidden)
            XCTAssertEqual(cell.label.stringValue, "")
            XCTAssertEqual(try pixels(h, "target", id).count(Self.drawn), 0)
        }
    }

    func testTargetColumnForACueTargetingCue() async throws {
        let rig = try await Rig.open()
        let stop = try await add(.stop, rig)
        let h = try await harness(rig)
        await assertEventually { h.vc.node(stop) != nil }
        func assertShows(_ id: ModelID, _ text: String, line: UInt = #line) throws {
            let cell = try XCTUnwrap(h.cell("target", id), line: line)
            XCTAssertEqual(cell.label.stringValue, text, line: line)
            XCTAssertFalse(cell.label.isHidden, line: line)
            XCTAssertTrue(cell.images[0].isHidden, "no marker", line: line)
            XCTAssertTrue(cell.chooseButton.isHidden, "no button", line: line)
            XCTAssertGreaterThan(try pixels(h, "target", id).count(Self.drawn), 8, "drawn", line: line)
        }
        try assertShows(H.fade, "1")
        XCTAssertEqual(h.cell("target", H.fade)?.label.alignment, .center)
        XCTAssertEqual(h.cell("target", H.fade)?.label.textColor, .labelColor)
        // No target: a question mark, in the colour QLab draws it.
        try assertShows(stop, "?")
        XCTAssertEqual(h.cell("target", stop)?.label.textColor, .systemYellow)
        // A target with no number: its name.
        _ = await rig.store.send(command: .setProperty(stop, .target(H.fade)))
        await assertEventually { h.cell("target", stop)?.label.stringValue == "fade and stop Intro" }
        try assertShows(stop, "fade and stop Intro")
        XCTAssertEqual(h.cell("target", stop)?.label.textColor, .labelColor)
        // Show Mode changes nothing here.
        h.vc.isEditLocked = true
        try assertShows(H.fade, "1")
    }

    func testTargetCellButtonChoosesAFile() async throws {
        let (rig, empty) = try await targetRig()
        let wc = WorkspaceWindowController(store: rig.store)
        let wav = try tempFiles(["chosen.wav"])[0]
        var picked: URL?
        var asked = 0
        wc.pickFile = { _ in
            asked += 1
            return picked
        }
        show(wc.cueList.view)
        await assertEventually { self.targetCell(wc, empty)?.chooseButton.isHidden == false }
        let fileMedia = rig.store.model?.cue(H.intro)?.raw["kind"]?["media"]?.stringValue
        let doorMedia = rig.store.model?.cue(H.door)?.raw["kind"]?["media"]?.stringValue
        let emptyCell = try XCTUnwrap(targetCell(wc, empty))
        XCTAssertEqual(emptyCell.chooseButton.toolTip, loc("inspector.target.choose"))
        wc.cueList.selectAsUser([H.fade])
        // Cancelling changes nothing.
        try click(emptyCell.chooseButton)
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(rig.store.model?.cue(empty)?.raw["kind"]?["media"]?.stringValue ?? "", "")
        // No file yet: the picked file is set, and the cell still draws only its button.
        picked = wav
        try click(emptyCell.chooseButton)
        await assertEventually {
            rig.store.model?.cue(empty)?.raw["kind"]?["media"]?.stringValue == wav.standardizedFileURL.path
        }
        XCTAssertEqual(asked, 2)
        XCTAssertEqual(wc.cueList.selectedIDs(), [H.fade], "the click leaves the selection")
        XCTAssertEqual(targetCell(wc, empty)?.label.stringValue, "", "no file name")
        let picks = try cellPixels(wc, empty)
        XCTAssertGreaterThan(picks.count(Self.drawn), 8, "the button is drawn")
        XCTAssertEqual(picks.count(Self.drawn), middle(picks).count(Self.drawn), "and nothing else")
        // A cue already holding a file: cancelled, then replaced; only that cue changes.
        let fileCell = try XCTUnwrap(targetCell(wc, H.intro))
        picked = nil
        try click(fileCell.chooseButton)
        XCTAssertEqual(asked, 3)
        XCTAssertEqual(rig.store.model?.cue(H.intro)?.raw["kind"]?["media"]?.stringValue, fileMedia)
        picked = wav
        try click(fileCell.chooseButton)
        await assertEventually {
            rig.store.model?.cue(H.intro)?.raw["kind"]?["media"]?.stringValue == wav.standardizedFileURL.path
        }
        XCTAssertEqual(asked, 4)
        XCTAssertEqual(rig.store.model?.cue(H.door)?.raw["kind"]?["media"]?.stringValue, doorMedia)
        // Show Mode: the column is drawn as in Edit Mode, and a click already on its way asks nothing.
        let onChoose = try XCTUnwrap(targetCell(wc, H.door)?.onChoose)
        let editPixels = try cellPixels(wc, H.door)
        wc.setShowMode(true)
        await settle()
        XCTAssertTrue([empty, H.intro, H.door].allSatisfy { self.targetCell(wc, $0)?.chooseButton.isHidden == false })
        XCTAssertEqual(drawnMask(try cellPixels(wc, H.door)), drawnMask(editPixels), "the same glyph in Show Mode")
        onChoose()
        XCTAssertEqual(asked, 4)
    }

    func testInspectorTargetFieldGlyphs() async throws {
        let (rig, empty) = try await targetRig()
        let wc = WorkspaceWindowController(store: rig.store)
        wc.cueList.view.frame = NSRect(x: 0, y: 0, width: 800, height: 400)
        show(wc.inspector.view)
        wc.cueList.selectAsUser([empty])
        await assertEventually { wc.inspector.cueForEdit?.id == empty }
        XCTAssertFalse(wc.inspector.clearTargetButton.isEnabled, "no target: nothing to clear")
        XCTAssertNotNil(wc.inspector.chooseButton.image)
        wc.cueList.selectAsUser([H.door])
        await assertEventually { wc.inspector.cueForEdit?.id == H.door }
        let clear = wc.inspector.clearTargetButton
        XCTAssertTrue(clear.isEnabled)
        XCTAssertEqual(clear.image?.accessibilityDescription, loc("inspector.target.clear"))
        let drawnClear = try drawnGlyphs(clear, .fieldClear, label: loc("inspector.target.clear"))
        XCTAssertGreaterThan(drawnClear.shown.count(Self.drawn), 8, "the clear glyph is drawn")
        XCTAssertEqual(drawnMask(drawnClear.shown), drawnMask(drawnClear.icon), "from the icon table")
        let choose = try drawnGlyphs(wc.inspector.chooseButton, .fieldChoose, label: loc("inspector.target.choose"))
        XCTAssertGreaterThan(choose.shown.count(Self.drawn), 8, "the choose glyph is drawn")
        XCTAssertEqual(drawnMask(choose.shown), drawnMask(choose.icon), "from the icon table")
        clear.performClick(nil)
        await assertEventually { (rig.store.model?.cue(H.door)?.raw["kind"]?["media"]?.stringValue ?? "").isEmpty }
        await assertEventually { wc.inspector.targetField.stringValue == "" }
        XCTAssertEqual(targetCell(wc, H.door)?.label.stringValue, "", "the list cell holds no file")
        await assertEventually { !wc.inspector.clearTargetButton.isEnabled }
    }

    /// Flow: a Group cue's mode is changed in the inspector, and its row's type icon shows that
    /// mode's drawing, read out as the mode's name, for every mode and back to the timeline.
    func testAGroupCuesModeIsChangedItsRowIconChangesToThatModesDrawing() async throws {
        let rig = try await Rig.open()
        let h = try await harness(rig)
        let inspector = InspectorViewController(store: rig.store)
        _ = inspector.view
        let group = H.group
        h.vc.selectAsUser([group])
        inspector.setSelection([group])
        await assertEventually { inspector.cueForEdit?.id == group }
        let tab = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "mode" })
        inspector.tabView.selectTabViewItem(tab)
        func rowIcon() -> NSImageView? { h.cell("status", group)?.images[4] }
        XCTAssertEqual(Icon.drawing(shownBy: rowIcon()?.image), .kindGroup)
        XCTAssertEqual(rowIcon()?.accessibilityLabel(), loc("cue.type.group.timeline"))
        let modes = InspectorViewController.groupModes.dropFirst() + ["timeline"]
        for mode in modes {
            let expected = try XCTUnwrap(CueKindStyle.groupModes[mode], mode)
            inspector.groupModeRadios[try XCTUnwrap(InspectorViewController.groupModes.firstIndex(of: mode))]
                .performClick(nil)
            await assertEventually(mode) {
                rig.store.model?.cue(group)?.raw["kind"]?["mode"]?["type"]?.stringValue == mode
            }
            await assertEventually("\(mode): the row's drawing") {
                Icon.drawing(shownBy: rowIcon()?.image) == expected.icon
            }
            XCTAssertEqual(rowIcon()?.accessibilityLabel(), loc(expected.labelKey), mode)
            XCTAssertEqual(rowIcon()?.isHidden, false, mode)
        }
    }

    func testDurationShowsTheDuration() async throws {
        let rig = try await timingRig()
        let h = try await harness(rig)
        await assertEventually { rig.store.mediaDurations[self.ten]?.duration == 10 }
        XCTAssertEqual(h.cell("duration", ten)?.label.stringValue, "00:10.00")
        XCTAssertEqual(h.cell("duration", five)?.label.stringValue, "00:05.00")
        XCTAssertEqual(h.cell("duration", memo)?.label.stringValue, "", "an instantaneous cue has none")
        XCTAssertEqual(try pixels(h, "duration", ten).count(Self.greenish), 0, "and no progress outline")
    }

    /// A cue that loops with no end: one pass before GO and after a stop; while it runs the cell counts the
    /// time gone through the passes, and the bar follows the pass under way, starting again each time round.
    func testALoopingCueCountsTheTimeGoneThroughItsPassesInTheDurationCell() async throws {
        let rig = try await timingRig(loopsForever: true)
        let h = try await harness(rig)
        await assertEventually { rig.store.mediaDurations[self.five]?.duration == 5 }
        XCTAssertNil(rig.store.mediaDurations[ten]?.duration, "the engine sends no duration for a forever loop")
        XCTAssertEqual(h.cell("duration", ten)?.label.stringValue, "00:10.00", "before GO")
        XCTAssertEqual(h.cell("duration", five)?.label.stringValue, "00:05.00", "a play-once cue is unchanged")
        try await go(rig)
        try await rig.advance(4)
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 3.9 }
        let first = try XCTUnwrap(CueTime.parse(h.cell("duration", ten)?.label.stringValue ?? ""))
        XCTAssertEqual(first, 4, accuracy: 0.1, "four seconds into the first pass")
        let bar = try XCTUnwrap(try pixels(h, "duration", ten).fillExtent(Self.greenish), "the bar is drawn")
        XCTAssertEqual(bar.upperBound, 0.4, accuracy: 0.06)
        try await rig.advance(8)  // into the second pass
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 11.9 }
        XCTAssertEqual(rig.store.cueStates[ten]?.state, .running)
        let second = try XCTUnwrap(CueTime.parse(h.cell("duration", ten)?.label.stringValue ?? ""))
        XCTAssertEqual(second, 12, accuracy: 0.1, "the clock runs on through the passes")
        XCTAssertEqual(
            try XCTUnwrap(try pixels(h, "duration", ten).fillExtent(Self.greenish)).upperBound, 0.2, accuracy: 0.06)
        guard case .success = await rig.store.transport(.stop(cue: ten, fadeOut: nil)) else { return XCTFail("stop") }
        try await rig.advance(1)
        await assertEventually { rig.store.cueStates[self.ten]?.state != .running }
        XCTAssertEqual(h.cell("duration", ten)?.label.stringValue, "00:10.00", "after a stop")
    }

    /// Flows "Slices and loops run at the rate" and "Narrow window and Show Mode" (a looping cue shows the rate it
    /// plays at): a 10 s file looping at rate 2 reads one 5 s pass before GO; counting down, the cell shows
    /// what is left of the pass in seconds as they pass, and a rate edited while it plays is heard and
    /// counted at once.
    func testALoopingCueAtARateCountsItsPassAsItPlaysAndFollowsAnEditOfTheRate() async throws {
        let rig = try await timingRig(loopsForever: true, rate: 2)
        let h = try await harness(rig)
        await assertEventually("one pass at the rate") { h.cell("duration", self.ten)?.label.stringValue == "00:05.00" }
        try pressHeader(h, at: headerRect(h, "duration").midX)
        XCTAssertEqual(h.vc.timeShown["duration"], .remaining)
        try await go(rig)
        for _ in 0..<3 { try await rig.advance(0.5) }
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 1.4 }
        let left = try XCTUnwrap(CueTime.parse(h.cell("duration", ten)?.label.stringValue ?? ""))
        XCTAssertEqual(left, 3.5, accuracy: 0.1, "1.5 s into a 5 s pass")
        let bar = try XCTUnwrap(try pixels(h, "duration", ten).fillExtent(Self.greenish), "the bar is drawn")
        XCTAssertEqual(bar.upperBound, 0.3, accuracy: 0.06)
        _ = await rig.store.send(command: .setProperty(ten, .kindFields(["rate": .double(0.5)])))
        await assertEventually { PlaybackRate.of(rig.store.model?.cue(self.ten)?.raw["kind"]?["rate"]) == 0.5 }
        // 3 s of the file at 2, then 2 s at a half: 6 s of it are left, 12 s to come (the new rate comes in 0.1 s late).
        for _ in 0..<4 { try await rig.advance(0.5) }
        await assertEventually("plays at a half") { abs(rig.store.playRate(self.ten) - 0.5) < 1e-6 }
        func leftNow() -> Double { CueTime.parse(h.cell("duration", ten)?.label.stringValue ?? "") ?? .nan }
        await assertEventually("counts at a half") { abs(leftNow() - 11.75) <= 0.35 }
        XCTAssertEqual(leftNow(), 11.75, accuracy: 0.35, "what is left of the pass, at the new rate")
    }

    /// The cue list at 520 pt wide, where the time columns are squeezed to their least.
    private func leastList(_ rig: Rig) async throws -> (h: H, window: NSWindow, duration: () throws -> NSTableColumn) {
        let h = try await harness(rig)
        let window = try XCTUnwrap(self.window)
        window.setContentSize(NSSize(width: 520, height: 400))
        window.layoutIfNeeded()
        return (
            h, window,
            { try XCTUnwrap(h.spy.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("duration"))) }
        )
    }

    /// Flow (#761): a looping pre-show cue running past an hour in a list squeezed to its least width shows
    /// its whole running time; the columns widen once when the shown time reaches an hour, not on the ticks
    /// before it nor after, and narrow again after a stop.
    func testACueLoopingPastAnHourShowsItsWholeTimeAtTheLeastWidth() async throws {
        let rig = try await timingRig(loopsForever: true)
        let (h, window, duration) = try await leastList(rig)
        let narrow = try duration().width
        // Load to a time just under the hour (the running time counts from there), then GO.
        guard case .success = await rig.store.transport(.load(cue: ten, at: 3590)) else {
            return XCTFail("load")
        }
        await assertEventually { rig.store.cueStates[self.ten]?.state == .loaded }
        guard case .success = await rig.store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await rig.advance(0.5)
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 3590 }
        XCTAssertNil(rig.store.progress[ten]?.remaining, "a looping cue has no end")
        window.layoutIfNeeded()
        try await rig.advance(5)
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 3595 }
        window.layoutIfNeeded()
        // The tick is handed to the list again by hand: a layout the app already ran on its own would
        // otherwise hide a tick that asks for one.
        h.vc.handle(.progress([ten]))
        XCTAssertFalse(h.vc.view.needsLayout, "a tick below the hour lays nothing out")
        XCTAssertEqual(try duration().width, narrow, "and leaves the column alone")
        try await rig.advance(10)
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 3600 }
        window.layoutIfNeeded()
        let cell = try XCTUnwrap(h.cell("duration", ten))
        let shown = cell.label.stringValue
        XCTAssertTrue(shown.hasPrefix("1:"), "the running time is past an hour: \(shown)")
        let wide = try duration().width
        XCTAssertLessThanOrEqual(
            cell.label.attributedStringValue.size().width, wide - 4, "\(shown) is drawn whole at \(wide) pt")
        XCTAssertGreaterThan(wide, narrow, "the column widened for it")
        try await rig.advance(5)
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 3605 }
        window.layoutIfNeeded()
        h.vc.handle(.progress([ten]))
        XCTAssertFalse(h.vc.view.needsLayout, "later ticks lay nothing out")
        XCTAssertEqual(try duration().width, wide, "and the column stays wide")
        guard case .success = await rig.store.transport(.stop(cue: ten, fadeOut: nil)) else {
            return XCTFail("stop")
        }
        try await rig.advance(1)
        await assertEventually { self.rig(rig, isStopped: self.ten) }
        window.layoutIfNeeded()
        XCTAssertEqual(try duration().width, narrow, "narrow again once nothing shown needs the hour")
    }

    /// A looping group loaded to a time past an hour reads that time whole at the least width.
    func testALoopingGroupLoadedPastAnHourShowsItsWholeTimeAtTheLeastWidth() async throws {
        let rig = try await timingRig(loopingGroup: true)
        let (h, window, duration) = try await leastList(rig)
        let narrow = try duration().width
        guard case .success = await rig.store.transport(.load(cue: loopGroup, at: 3900)) else {
            return XCTFail("load")
        }
        await assertEventually("the loaded time is shown") {
            h.cell("duration", self.loopGroup)?.label.stringValue == "1:05:00.00"
        }
        window.layoutIfNeeded()
        let cell = try XCTUnwrap(h.cell("duration", loopGroup))
        let wide = try duration().width
        XCTAssertLessThanOrEqual(
            cell.label.attributedStringValue.size().width, wide - 4, "1:05:00.00 is drawn whole at \(wide) pt")
        XCTAssertGreaterThan(wide, narrow, "the column widened for it")
    }

    private func rig(_ rig: Rig, isStopped id: ModelID) -> Bool { rig.store.progress[id] == nil }

    func testRunningCueCountsAndShowsProgressInTheDurationCell() async throws {
        let rig = try await timingRig()
        let h = try await harness(rig)
        await assertEventually { rig.store.mediaDurations[self.ten]?.duration == 10 }
        try await go(rig)
        try await rig.advance(4)
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 3.9 }
        let gone = try XCTUnwrap(CueTime.parse(h.cell("duration", ten)?.label.stringValue ?? ""))
        XCTAssertEqual(gone, 4, accuracy: 0.1, "the text counts the time gone")
        let drawn = try pixels(h, "duration", ten)
        let reach = try XCTUnwrap(drawn.fillExtent(Self.greenish), "outlined and filled in green")
        XCTAssertEqual(reach.upperBound, 0.4, accuracy: 0.06, "to about 40 % of the cell")
        XCTAssertEqual(reach.lowerBound, 0, accuracy: 0.03)
        // It ends: the outline is gone and the cell reads the duration again.
        try await rig.advance(7)
        await assertEventually { rig.store.cueStates[self.ten]?.state != .running }
        XCTAssertEqual(try pixels(h, "duration", ten).count(Self.greenish), 0)
        XCTAssertEqual(h.cell("duration", ten)?.label.stringValue, "00:10.00")
    }

    func testPausedCueKeepsItsProgressInYellow() async throws {
        let rig = try await timingRig()
        let h = try await harness(rig)
        await assertEventually { rig.store.mediaDurations[self.ten]?.duration == 10 }
        try await go(rig)
        try await rig.advance(4)
        await assertEventually { (rig.store.progress[self.ten]?.elapsed ?? 0) >= 3.9 }
        guard case .success = await rig.store.transport(.pause(cue: ten)) else { return XCTFail("pause") }
        try await rig.advance(0.05)
        await assertEventually { rig.store.cueStates[self.ten]?.state == .paused }
        let status = try pixels(h, "status", ten)
        XCTAssertGreaterThan(status.count(Self.yellowish), 8, "the paused icon is drawn")
        XCTAssertEqual(try XCTUnwrap(h.cell("status", ten)).images[1].accessibilityLabel(), loc("cue.state.paused"))
        let first = try XCTUnwrap(
            try pixels(h, "duration", ten).fillExtent(Self.yellowTint), "progress drawn in yellow")
        XCTAssertEqual(first.upperBound, 0.4, accuracy: 0.06)
        XCTAssertEqual(try pixels(h, "duration", ten).count(Self.greenish), 0)
        try await rig.advance(2)
        let later = try XCTUnwrap(try pixels(h, "duration", ten).fillExtent(Self.yellowTint))
        XCTAssertEqual(later.upperBound, first.upperBound, accuracy: 0.02, "stays where it stopped")
    }
}

/// AUD-07, UI-01: the output device lost while a cue plays (QLab 5, measured): the playing cue's row
/// shows the paused mark with its time standing still, an idle cue routed to the device shows
/// broken, nothing resumes when the device returns, Resume All only clears the mark and GO plays the
/// cue from its start. The demo show on an engine of the test's own (its virtual device stands for
/// the interface), read from the list's own cells.
@MainActor
final class DeviceLossRowTests: XCTestCase {
    typealias H = CueListHarness
    var engine: TestEngine!

    override func setUp() async throws {
        engine = try await TestEngine.start()
    }

    override func tearDown() async throws { engine?.stop() }

    /// The demo show's list, groups open, with Intro playing for 0.4 s.
    private func playing() async throws -> H {
        let h = try await H(collapsed: false, rig: try await Rig.open("Demo", on: engine))
        guard case .success = await h.store.transport(.start(cue: H.intro)) else {
            XCTFail("start")
            return h
        }
        try await h.rig.advance(0.4)
        await assertEventually { h.store.cueStates[H.intro]?.state == .running }
        return h
    }

    private func lose(_ h: H) async throws {
        guard case .success = await engine.request(.loseDevice()) else { return XCTFail("lose_device") }
        try await h.rig.advance(0.5)
    }

    private func restore(_ h: H) async throws {
        guard case .success = await engine.request(.restoreDevice()) else { return XCTFail("restore_device") }
        // The next device-list read finds it and the stream reopens.
        try await h.rig.advance(2)
    }

    private func mark(_ h: H, _ id: ModelID) throws -> NSImageView {
        try XCTUnwrap(h.cell("status", id)).images[1]
    }

    private func time(_ h: H, _ id: ModelID) -> String? { h.cell("duration", id)?.label.stringValue }

    func testACuePlayingWhenItsDeviceIsDisconnectedShowsThePausedMarkWithItsTimeStandingStill() async throws {
        let h = try await playing()
        try await lose(h)
        await assertEventually { h.store.cueStates[H.intro]?.state == .paused }
        XCTAssertEqual(h.store.cueStates[H.intro]?.reason, .deviceLost)
        let icon = try mark(h, H.intro)
        XCTAssertFalse(icon.isHidden)
        XCTAssertEqual(icon.accessibilityLabel(), loc("cue.state.paused"))
        XCTAssertEqual(icon.toolTip, "Cue 1 “Intro”\n\(loc("cue.state.paused")): \(loc("paused.device_lost"))")
        // Its time stands where the loss stopped it, also once device time runs on again.
        let shown = try XCTUnwrap(time(h, H.intro))
        let elapsed = try XCTUnwrap(h.store.progress[H.intro]?.elapsed)
        XCTAssertEqual(elapsed, 0.4, accuracy: 0.05)
        try await restore(h)
        try await h.rig.advance(1)
        XCTAssertEqual(time(h, H.intro), shown)
        XCTAssertEqual(try XCTUnwrap(h.store.progress[H.intro]?.elapsed), elapsed, accuracy: 0.001)
        // The Warnings list says the device was lost (one entry for it, gone now it is back) and
        // why the cue's own row is paused.
        XCTAssertTrue(h.store.runtimeWarnings.contains { $0.json["code"]?.stringValue == "device_lost" })
        XCTAssertFalse(WarningRows.make(store: h.store).contains { $0.cue == nil }, "the device is back")
        let row = try XCTUnwrap(WarningRows.make(store: h.store).first { $0.cue == H.intro })
        XCTAssertEqual(row.detail, loc("paused.device_lost"))
        // D2: the words hold with the device back: they say it cannot be resumed and how to play
        // it again (the playhead on it, then GO, which plays the standby cue), never to reconnect
        // a device that is connected, and do not repeat the state's own name.
        let words = loc("paused.device_lost")
        XCTAssertFalse(words.lowercased().contains("reconnect"), words)
        XCTAssertFalse(words.hasPrefix(loc("cue.state.paused")), words)
        XCTAssertTrue(words.contains("playhead") && words.contains("cannot be resumed"), words)
    }

    func testACueRoutedToThatDeviceThatWasNotPlayingShowsBrokenWithTheDeviceReason() async throws {
        let h = try await playing()
        guard case .success = await h.store.transport(.load(cue: H.rain, at: 0)) else { return XCTFail("load") }
        try await h.rig.advance(0.1)
        await assertEventually { h.store.cueStates[H.rain]?.state == .loaded }
        try await lose(h)
        for id in [H.door, H.rain] {
            await assertEventually { h.store.problems[id] != nil }
            let icon = try mark(h, id)
            XCTAssertEqual(icon.accessibilityLabel(), loc("cue.state.broken"), "\(id)")
            let tip = try XCTUnwrap(icon.toolTip, "\(id)")
            XCTAssertTrue(tip.contains("\n\(loc("cue.state.broken")): "), tip)
        }
    }

    func testReconnectingLeavesThePausedCueSilentAndClearsTheIdleCuesBreak() async throws {
        let h = try await playing()
        try await lose(h)
        await assertEventually { h.store.cueStates[H.intro]?.state == .paused }
        await assertEventually { h.store.problems[H.door] != nil }
        try await restore(h)
        let before = h.store.progress[H.intro]?.elapsed
        try await h.rig.advance(1)
        // Still paused and not playing: its time does not move.
        XCTAssertEqual(h.store.cueStates[H.intro]?.state, .paused)
        XCTAssertEqual(h.store.progress[H.intro]?.elapsed, before)
        XCTAssertEqual(try mark(h, H.intro).accessibilityLabel(), loc("cue.state.paused"))
        await assertEventually { h.store.problems[H.door] == nil }
        XCTAssertEqual(h.store.cueStates[H.door]?.state ?? .idle, .idle)
        XCTAssertTrue(try mark(h, H.door).isHidden, "idle: no mark")
    }

    func testResumeAllAfterTheLossClearsThePausedMarkAndTheCueIsIdle() async throws {
        let h = try await playing()
        try await lose(h)
        try await restore(h)
        await assertEventually { h.store.cueStates[H.intro]?.state == .paused }
        guard case .success = await h.store.transport(.resumeAll) else { return XCTFail("resume_all") }
        try await h.rig.advance(0.5)
        await assertEventually { (h.store.cueStates[H.intro]?.state ?? .idle) == .idle }
        XCTAssertNil(h.store.progress[H.intro], "it does not play on")
        XCTAssertTrue(try mark(h, H.intro).isHidden, "idle: no mark")
        XCTAssertEqual(time(h, H.intro), "00:01.00", "the duration again")
    }

    func testGoOnThatCueOnceTheDeviceIsBackPlaysItFromItsStart() async throws {
        let h = try await playing()
        try await lose(h)
        try await restore(h)
        await assertEventually { h.store.cueStates[H.intro]?.state == .paused }
        guard case .success = await h.store.transport(.start(cue: H.intro)) else { return XCTFail("start") }
        try await h.rig.advance(0.1)
        await assertEventually { h.store.cueStates[H.intro]?.state == .running }
        XCTAssertEqual(try mark(h, H.intro).accessibilityLabel(), loc("cue.state.running"))
        let elapsed = try XCTUnwrap(h.store.progress[H.intro]?.elapsed)
        XCTAssertLessThan(elapsed, 0.2, "from its start, not from where the loss stopped it")
    }

    /// The pre-wait case as the app shows it (fading and post-wait, and two devices, are proven on
    /// the engine): a pre-waiting cue reads paused with its countdown frozen, is idle again by
    /// itself once the device is back, and never fires; a cue the operator had paused reads broken.
    func testPreWaitingPostWaitingFadingAndAlreadyPausedCuesOnTheLostDeviceShowWhatQLabShows() async throws {
        let h = try await H(collapsed: false, rig: try await Rig.open("Demo", on: engine))
        guard case .success = await h.store.send(command: .setProperty(H.intro, .preWait(2))) else {
            return XCTFail("pre-wait")
        }
        guard case .success = await h.store.transport(.start(cue: H.rain)) else { return XCTFail("start rain") }
        try await h.rig.advance(0.2)
        guard case .success = await h.store.transport(.pause(cue: H.rain)) else { return XCTFail("pause rain") }
        guard case .success = await h.store.transport(.start(cue: H.intro)) else { return XCTFail("start intro") }
        try await h.rig.advance(0.5)
        await assertEventually { h.store.cueStates[H.intro]?.state == .preWaiting }
        await assertEventually { h.store.cueStates[H.rain]?.state == .paused }
        try await lose(h)
        await assertEventually { h.store.cueStates[H.intro]?.state == .paused }
        XCTAssertEqual(h.store.cueStates[H.intro]?.reason, .deviceLost)
        XCTAssertEqual(try mark(h, H.intro).accessibilityLabel(), loc("cue.state.paused"))
        await assertEventually { h.store.cueStates[H.rain]?.state == .broken }
        XCTAssertEqual(try mark(h, H.rain).accessibilityLabel(), loc("cue.state.broken"))
        // The countdown stands where the loss stopped it.
        let frozen = try XCTUnwrap(h.cell("preWait", H.intro)?.label.stringValue)
        XCTAssertNotEqual(frozen, CueTime.format(2), "the countdown, not the pre-wait setting")
        try await h.rig.advance(1)
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.stringValue, frozen)
        // Back: idle by itself, the countdown gone, and the cue never plays.
        try await restore(h)
        await assertEventually { (h.store.cueStates[H.intro]?.state ?? .idle) == .idle }
        XCTAssertTrue(try mark(h, H.intro).isHidden, "idle: no mark")
        XCTAssertEqual(h.cell("preWait", H.intro)?.label.stringValue, CueTime.format(2))
        try await h.rig.advance(3)
        XCTAssertEqual(
            h.store.cueStates[H.intro]?.state ?? .idle, .idle, "the pre-wait left over from before the loss never fires"
        )
        XCTAssertNil(h.store.progress[H.intro])
    }

    /// A looping cue the loss left paused reads as an operator-paused one: the time gone through its
    /// passes, with the yellow fill at its place in the pass it was on, both standing still.
    func testALoopingCueLeftPausedByTheLossShowsItsPlaceInTheLoopWithItsFill() async throws {
        let h = try await H(collapsed: false, rig: try await Rig.open("Demo", on: engine))
        guard case .success = await h.store.transport(.start(cue: H.rain)) else { return XCTFail("start") }
        try await h.rig.advance(3.3)
        await assertEventually { h.store.cueStates[H.rain]?.state == .running }
        let playing = try XCTUnwrap(h.store.progress[H.rain])
        XCTAssertNil(playing.remaining, "it loops for ever")
        try await lose(h)
        await assertEventually { h.store.cueStates[H.rain]?.state == .paused }
        let p = try XCTUnwrap(h.store.progress[H.rain])
        let position = try XCTUnwrap(p.position, "its place in the file")
        XCTAssertLessThan(position, 2, "inside the 2 s file")
        let shown = try XCTUnwrap(time(h, H.rain))
        XCTAssertEqual(
            try XCTUnwrap(CueTime.parse(shown)), p.elapsed, accuracy: 0.02, "the clock ran on through the passes")
        XCTAssertGreaterThan(try XCTUnwrap(CueTime.parse(shown)), 2, shown)
        let fill = try XCTUnwrap(h.cell("duration", H.rain)?.progress.progress, "the bar stays")
        XCTAssertGreaterThan(fill.fraction, 0)
        XCTAssertEqual(fill.colour, MarkColour.caution)
        try await h.rig.advance(1)
        XCTAssertEqual(time(h, H.rain), shown, "standing still")
        XCTAssertEqual(h.cell("duration", H.rain)?.progress.progress?.fraction, fill.fraction)
    }

    /// A running group whose playing children the loss left paused reads paused with them, keeps
    /// the mark after the return, and Resume All clears it.
    func testARunningGroupWhoseChildrenTheLossLeftPausedShowsPausedWithThem() async throws {
        let h = try await H(collapsed: false, rig: try await Rig.open("Demo", on: engine))
        guard case .success = await h.store.transport(.start(cue: H.group)) else { return XCTFail("start") }
        try await h.rig.advance(0.5)
        await assertEventually { h.store.cueStates[H.rain]?.state == .running }
        try await lose(h)
        let wc = WorkspaceWindowController(store: h.store)
        await assertEventually { h.store.cueStates[H.group]?.state == .paused }
        XCTAssertEqual(h.store.cueStates[H.group]?.reason, .deviceLost)
        // Its time stands where the loss stopped it, as its children's does.
        XCTAssertEqual(try XCTUnwrap(h.store.progress[H.group]?.elapsed), 0.5, accuracy: 0.05)
        // The Active Cues list keeps it, and Door slam's bar shows the part it had played.
        await assertEventually { wc.sidebar.activeCues.contains(H.group) }
        let row = try XCTUnwrap(wc.sidebar.activeCues.firstIndex(of: H.door))
        let cell = try XCTUnwrap(
            wc.sidebar.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell)
        let door = try XCTUnwrap(h.store.progress[H.door])
        let played = door.elapsed / (door.elapsed + (door.remaining ?? 0))
        XCTAssertGreaterThan(played, 0.2)
        XCTAssertEqual(cell.bar.doubleValue, played, accuracy: 0.01)
        XCTAssertEqual(try mark(h, H.group).accessibilityLabel(), loc("cue.state.paused"))
        XCTAssertEqual(try mark(h, H.rain).accessibilityLabel(), loc("cue.state.paused"))
        try await restore(h)
        XCTAssertEqual(h.store.cueStates[H.group]?.state, .paused, "kept after the return")
        guard case .success = await h.store.transport(.resumeAll) else { return XCTFail("resume_all") }
        try await h.rig.advance(0.5)
        await assertEventually { (h.store.cueStates[H.rain]?.state ?? .idle) == .idle }
        XCTAssertNotEqual(h.store.cueStates[H.group]?.state, .paused)
        XCTAssertNotEqual(try mark(h, H.group).accessibilityLabel(), loc("cue.state.paused"))
    }

    func testInShowModeTheSameMarksShowAndNoAlert() async throws {
        let h = try await playing()
        let wc = WorkspaceWindowController(store: h.store)
        guard case .success = await h.store.setShowMode(true).value else { return XCTFail("show mode") }
        try await lose(h)
        await assertEventually { h.store.cueStates[H.intro]?.state == .paused }
        XCTAssertEqual(try mark(h, H.intro).accessibilityLabel(), loc("cue.state.paused"))
        await assertEventually { h.store.problems[H.door] != nil }
        XCTAssertEqual(try mark(h, H.door).accessibilityLabel(), loc("cue.state.broken"))
        XCTAssertNil(wc.window?.attachedSheet, "no alert")
    }
}

/// What the list draws while its columns move (the window resized, the sidebar shown and hidden, Show
/// Mode on and off) with cues playing, so rows are redrawn for their progress all the while, each change
/// made just as the operator opens or closes a group with its triangle (#715); and the column header at
/// the least window size (#718).
@MainActor
final class CueListColumnLayoutTests: XCTestCase {
    typealias H = CueListHarness
    private var wc: WorkspaceWindowController?
    private var rig: Rig?

    override func tearDown() async throws {
        wc?.window?.close()
        wc = nil
        rig = nil
    }

    private var outline: NSOutlineView { wc!.cueList.outlineView }

    /// The Demo show in a dark workspace window of `size`, its group open, with `cues` playing.
    private func open(_ size: NSSize, show: String = "Demo", playing cues: [ModelID] = []) async throws
        -> WorkspaceWindowController
    {
        let rig = try await Rig.open(show)
        self.rig = rig
        let wc = WorkspaceWindowController(store: rig.store)
        self.wc = wc
        let window = try XCTUnwrap(wc.window)
        window.appearance = NSAppearance(named: .darkAqua)
        window.setContentSize(size)
        window.contentView?.layoutSubtreeIfNeeded()
        if show == "Demo" {
            let group = try XCTUnwrap(wc.cueList.node(H.group))
            if !outline.isItemExpanded(group) { outline.expandItem(group) }
        }
        for cue in cues {
            guard case .success = await rig.store.transport(.start(cue: cue)) else {
                XCTFail("start \(cue)")
                return wc
            }
        }
        try await rig.advance(0.2)
        await assertEventually { cues.allSatisfy { rig.store.progress[$0] != nil } }
        window.contentView?.layoutSubtreeIfNeeded()
        return wc
    }

    /// A click on the group's triangle, as the operator opens or closes it.
    private func clickTheGroupsTriangle() throws {
        let group = try XCTUnwrap(wc?.cueList.node(H.group))
        let row = outline.row(forItem: group)
        let triangle = try XCTUnwrap(
            outline.rowView(atRow: row, makeIfNecessary: true)?.subviews.compactMap { $0 as? NSButton }.first,
            "the group's triangle")
        let open = outline.isItemExpanded(group)
        triangle.performClick(nil)
        XCTAssertNotEqual(outline.isItemExpanded(group), open, "the click opened or closed the group")
    }

    /// The window drawn as the operator sees it, then each cell of each row on screen against its column:
    /// one line for each cell that is missing, hidden or not where its column is, for a row not as wide as
    /// the list, and for each cell left in a row that is no longer one of its columns' (it still draws).
    private func misplacedCells() throws -> [String] {
        let window = try XCTUnwrap(wc?.window)
        window.contentView?.layoutSubtreeIfNeeded()
        _ = try renderView(try XCTUnwrap(window.contentView?.superview), scale: 1)
        let rows = outline.rows(in: outline.visibleRect)
        var out: [String] = []
        for row in rows.lowerBound..<rows.upperBound {
            guard let rowView = outline.rowView(atRow: row, makeIfNecessary: false) else { continue }
            let name = (outline.item(atRow: row) as? CueNode)?.cue.displayName ?? "row \(row)"
            let width = outline.rect(ofRow: row).width
            if abs(rowView.frame.width - width) > 1 {
                out.append("\(name): the row is \(Int(rowView.frame.width)) wide, the list \(Int(width))")
            }
            var cells = 0
            for column in 0..<outline.numberOfColumns {
                let id = outline.tableColumns[column].identifier.rawValue
                let want = outline.frameOfCell(atColumn: column, row: row)
                guard let cell = outline.view(atColumn: column, row: row, makeIfNecessary: false), !cell.isHidden
                else {
                    out.append("\(name) \(id): no cell")
                    continue
                }
                cells += 1
                let at = cell.convert(cell.bounds, to: outline)
                if abs(at.minX - want.minX) > 1 || abs(at.width - want.width) > 1 {
                    out.append(
                        "\(name) \(id): drawn at \(Int(at.minX))+\(Int(at.width)), "
                            + "its column is \(Int(want.minX))+\(Int(want.width))")
                }
            }
            let drawn = rowView.subviews.filter { $0 is CueCell && !$0.isHidden }.count
            if drawn > cells { out.append("\(name): \(drawn - cells) cell(s) left over from earlier columns") }
        }
        return out
    }

    /// The window resized to the least size and back, the sidebar shown and hidden, Show Mode on and off,
    /// each just as the group is opened or closed, with progress coming in after each.
    private func throughTheChanges(scrolled: Bool) async throws {
        let wc = try XCTUnwrap(self.wc)
        let window = try XCTUnwrap(wc.window)
        let wide = window.contentRect(forFrameRect: window.frame).size
        let changes: [(String, () -> Void)] = [
            ("the least size", { window.setContentSize(window.minSize) }),
            ("the sidebar shown", { wc.setVisible(.sidebar, true) }),
            ("Show Mode on", { wc.setShowMode(true) }),
            ("the wide size again", { window.setContentSize(wide) }),
            ("Show Mode off", { wc.setShowMode(false) }),
            ("the sidebar hidden", { wc.setVisible(.sidebar, false) }),
            ("the least size again", { window.setContentSize(window.minSize) }),
            ("the wide size at last", { window.setContentSize(wide) }),
        ]
        for (what, change) in changes {
            if scrolled { outline.scrollRowToVisible(outline.numberOfRows - 1) }
            try clickTheGroupsTriangle()
            change()
            try await rig?.advance(0.1)
            XCTAssertEqual(try misplacedCells(), [], "after \(what)")
        }
    }

    func testACuePlaysWhileTheWindowIsResizedTheSidebarToggledAndShowModeSwitchedAndEveryRowsCellsSitInTheColumns()
        async throws
    {
        _ = try await open(NSSize(width: 1300, height: 820), playing: [H.intro])
        XCTAssertEqual(try misplacedCells(), [], "playing, before anything moves")
        try await throughTheChanges(scrolled: false)
        XCTAssertNotNil(rig?.store.progress[H.intro], "the cue played throughout")
    }

    func testSeveralCuesPlayInAScrolledListThroughTheSameChangesAndEveryRowsCellsSitInTheColumns() async throws {
        // A short window: the list shows a few rows and is scrolled to its end.
        _ = try await open(NSSize(width: 1300, height: 560), playing: [H.intro, H.rain])
        outline.scrollRowToVisible(outline.numberOfRows - 1)
        XCTAssertGreaterThan(outline.rows(in: outline.visibleRect).location, 0, "the list is scrolled")
        XCTAssertEqual(try misplacedCells(), [], "playing, before anything moves")
        try await throughTheChanges(scrolled: true)
        XCTAssertNotNil(rig?.store.progress[H.intro], "both cues played throughout")
        XCTAssertNotNil(rig?.store.progress[H.rain])
    }

    /// What the rows draw in the column header's area and in a band just above the list (the cue
    /// toolbar's lower edge): the window drawn with the rows and without them, compared there.
    private func rowInk(threshold: CGFloat = 0.05) throws -> (header: Int, above: Int, below: Int) {
        let window = try XCTUnwrap(wc?.window)
        let frameView = try XCTUnwrap(window.contentView?.superview)
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        let header = try XCTUnwrap(outline.headerView)
        let rows = (0..<outline.numberOfRows).compactMap { outline.rowView(atRow: $0, makeIfNecessary: false) }
        let shown = try renderView(frameView, scale: 1, background: .black)
        for row in rows { row.isHidden = true }
        let bare = try renderView(frameView, scale: 1, background: .black)
        for row in rows { row.isHidden = false }
        func differing(_ area: NSRect) -> Int {
            var n = 0
            for y in Int(area.minY)..<Int(area.maxY) {
                let py = shown.pixelsHigh - 1 - y
                for x in Int(area.minX)..<Int(area.maxX) {
                    guard let p = shown.colorAt(x: x, y: py), let q = bare.colorAt(x: x, y: py) else { continue }
                    let d =
                        abs(p.redComponent - q.redComponent) + abs(p.greenComponent - q.greenComponent)
                        + abs(p.blueComponent - q.blueComponent)
                    if d > threshold { n += 1 }
                }
            }
            return n
        }
        let list = scroll.convert(scroll.bounds, to: nil)
        let above = NSRect(x: list.minX, y: list.maxY, width: list.width, height: 12)
        let head = header.convert(header.bounds, to: nil)
        let below = NSRect(x: list.minX, y: list.minY, width: list.width, height: head.minY - list.minY)
        return (differing(head), differing(above), differing(below))
    }

    func testAtTheLeastWindowSizeWithTheInspectorShownNoRowIsDrawnOverOrAboveTheColumnHeader() async throws {
        let wc = try await open(NSSize(width: 1200, height: 800))
        let window = try XCTUnwrap(wc.window)
        window.setContentSize(window.minSize)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(wc.isVisible(.inspector))
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        let header = try XCTUnwrap(outline.headerView)
        // The last cue, one in the middle and the first, each with every inspector tab it has.
        for cue in [H.radio, H.door, H.intro] {
            wc.cueList.selectAsUser([cue])
            for tab in wc.inspector.tabView.tabViewItems {
                wc.inspector.tabView.selectTabViewItem(tab)
                outline.scrollRowToVisible(outline.selectedRow)
                window.contentView?.layoutSubtreeIfNeeded()
                let what = "cue \(wc.cueList.node(cue)?.cue.displayName ?? "?"), tab \(tab.label)"
                let list = scroll.convert(scroll.bounds, to: nil)
                let head = header.convert(header.bounds, to: nil)
                XCTAssertEqual(head.maxY, list.maxY, accuracy: 0.5, "\(what): the header is the list's top edge")
                let ink = try rowInk()
                XCTAssertEqual(ink.header, 0, "\(what): rows drawn through the header")
                XCTAssertEqual(ink.above, 0, "\(what): rows drawn above the header")
                XCTAssertGreaterThan(ink.below, 100, "\(what): the rows are drawn below the header")
                // The selected row is whole between the header and the list's lower edge.
                let row = outline.convert(outline.rect(ofRow: outline.selectedRow), to: nil)
                XCTAssertLessThanOrEqual(row.maxY, head.minY + 0.5, "\(what): the selected row is below the header")
                XCTAssertGreaterThanOrEqual(row.minY, list.minY - 0.5, "\(what): and inside the list")
            }
        }
    }

    /// Every control shown in the selected inspector tab, whole inside the tab's content box, and the
    /// selected row whole in the list below its header. Real window, real engine.
    private func assertBasicsInsideTheInspector(_ what: String, file: StaticString = #filePath, line: UInt = #line)
        throws
    {
        let wc = try XCTUnwrap(self.wc)
        let window = try XCTUnwrap(wc.window)
        window.contentView?.layoutSubtreeIfNeeded()
        let tabs = wc.inspector.tabView
        let box = tabs.convert(tabs.contentRect, to: nil).insetBy(dx: -1, dy: -1)
        let page = try XCTUnwrap(tabs.selectedTabViewItem?.view)
        var seen = 0
        func visit(_ view: NSView) {
            guard !view.isHidden else { return }
            if view is NSControl {
                seen += 1
                let frame = view.convert(view.bounds, to: nil)
                XCTAssertTrue(
                    box.contains(frame), "\(what): \(type(of: view)) \(frame) is inside the inspector's box \(box)",
                    file: file, line: line)
            }
            for sub in view.subviews { visit(sub) }
        }
        visit(page)
        XCTAssertGreaterThan(seen, 8, "\(what): Basics' controls were checked", file: file, line: line)
        for field in [wc.inspector.numberField, wc.inspector.preWaitField, wc.inspector.postWaitField] {
            XCTAssertFalse(field.isHidden, what, file: file, line: line)
        }
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        let list = scroll.convert(scroll.bounds, to: nil)
        let head = try XCTUnwrap(outline.headerView).convert(outline.headerView?.bounds ?? .zero, to: nil)
        let row = outline.convert(outline.rect(ofRow: outline.selectedRow), to: nil)
        XCTAssertGreaterThanOrEqual(outline.selectedRow, 0, what, file: file, line: line)
        XCTAssertLessThanOrEqual(
            row.maxY, head.minY + 0.5, "\(what): the selected row is below the header", file: file, line: line)
        XCTAssertGreaterThanOrEqual(row.minY, list.minY - 0.5, "\(what): and inside the list", file: file, line: line)
    }

    /// Flow (#655): in a short window and at the default size, the inspector hidden and shown again, and Show
    /// Mode entered and left: all of Basics is inside the inspector's box and the selected row is visible.
    /// Unit test (openLabTests).
    func testTheInspectorHiddenThenShownAgainKeepsAllOfBasicsInsideItsBoxAndTheSelectedRowInView() async throws {
        for size in [
            NSSize(width: 900, height: 640), NSSize(width: 900, height: 520), NSSize(width: 1200, height: 800),
        ] {
            let wc = try await open(size)
            wc.cueList.selectAsUser([H.radio])
            outline.scrollRowToVisible(outline.selectedRow)
            let name = "\(Int(size.width))x\(Int(size.height))"
            wc.inspector.tabView.selectTabViewItem(at: 0)
            try assertBasicsInsideTheInspector("\(name) at the start")
            wc.setVisible(.inspector, false)
            wc.window?.contentView?.layoutSubtreeIfNeeded()
            wc.setVisible(.inspector, true)
            try assertBasicsInsideTheInspector("\(name) hidden then shown")
            wc.setShowMode(true)
            wc.window?.contentView?.layoutSubtreeIfNeeded()
            wc.setShowMode(false)
            try assertBasicsInsideTheInspector("\(name) Show Mode entered and left")
            wc.window?.close()
        }
    }

    /// Flow (#655): a scrolled cue list, the column header is opaque and no row is drawn under its titles, in
    /// a short window. Unit test (openLabTests).
    func testAScrolledListInAShortWindowDrawsNoRowUnderTheColumnHeader() async throws {
        let wc = try await open(NSSize(width: 900, height: 560))
        let window = try XCTUnwrap(wc.window)
        wc.setVisible(.inspector, false)
        wc.setVisible(.inspector, true)
        window.contentView?.layoutSubtreeIfNeeded()
        for target in [outline.numberOfRows - 1, outline.numberOfRows / 2, 1] {
            outline.scrollRowToVisible(target)
            let clip = try XCTUnwrap(outline.enclosingScrollView?.contentView)
            clip.scroll(to: NSPoint(x: 0, y: max(0, clip.bounds.origin.y - 20)))
            outline.enclosingScrollView?.reflectScrolledClipView(clip)
            window.contentView?.layoutSubtreeIfNeeded()
            let ink = try rowInk(threshold: 0.004)  // a faint see-through counts
            XCTAssertEqual(ink.header, 0, "rows drawn through the header (row \(target))")
            XCTAssertEqual(ink.above, 0, "rows drawn above the header (row \(target))")
            XCTAssertGreaterThan(ink.below, 100, "the rows are drawn below the header (row \(target))")
        }
    }

    /// Flow (#760): the least window with the sidebar shown, the cues five groups deep among them: every
    /// row's name draws at least its first letter and an ellipsis, none is cut through a letter, and the
    /// time columns gave up width (down to a whole time) before the Name column.
    func testAtTheLeastWidthEveryCuesNameShowsItsFirstLettersAndTheTimeColumnsGiveWayFirst() async throws {
        let wc = try await open(NSSize(width: 800, height: 800), show: "Nested")
        let window = try XCTUnwrap(wc.window)
        wc.setVisible(.sidebar, true)
        window.contentView?.layoutSubtreeIfNeeded()
        let deep: ModelID = "00000000-0000-0000-0000-000000000100"
        wc.cueList.selectAsUser([deep])
        window.contentView?.layoutSubtreeIfNeeded()
        let column = outline.column(withIdentifier: NSUserInterfaceItemIdentifier("name"))
        var deepest = 0
        for row in 0..<outline.numberOfRows {
            guard let cell = outline.view(atColumn: column, row: row, makeIfNecessary: true) as? CueCell else {
                continue
            }
            let label = cell.label
            XCTAssertEqual(label.lineBreakMode, .byTruncatingTail)
            let text = label.attributedStringValue
            XCTAssertTrue(
                WholeGlyphLabel.fits(text, in: label.frame.width),
                "row \(row) \(text.string) has room for a letter and an ellipsis (\(label.frame.width) pt)")
            XCTAssertGreaterThan(inkedPixels(of: label), 0, "row \(row) \(text.string) is drawn")
            if outline.level(forRow: row) > deepest { deepest = outline.level(forRow: row) }
        }
        XCTAssertGreaterThanOrEqual(deepest, 5, "the show nests five groups deep")
        let names = outline.tableColumns.first { $0.identifier.rawValue == "name" }
        for id in CueListViewController.timeColumns {
            let c = try XCTUnwrap(outline.tableColumns.first { $0.identifier.rawValue == id })
            XCTAssertEqual(c.width, wc.cueList.timeLeast(of: c), accuracy: 1, "\(id) gave up what it could")
            XCTAssertLessThan(c.width, CueListViewController.columns.first { $0.id == id }?.width ?? 0)
        }
        XCTAssertGreaterThan(names?.width ?? 0, 90, "the Name column is the widest after the first")
        let memo = try XCTUnwrap(
            outline.view(atColumn: column, row: outline.numberOfRows - 1, makeIfNecessary: true) as? CueCell)
        XCTAssertGreaterThan(inkedPixels(of: memo.label), 0, "a row with room still draws its name")
        XCTAssertTrue(WholeGlyphLabel.fits(NSAttributedString(string: "Group 1"), in: 200), "room: drawn whole")
        // Wide again: the time columns return to the widths they had.
        window.setContentSize(NSSize(width: 1400, height: 800))
        window.contentView?.layoutSubtreeIfNeeded()
        let spec = Dictionary(uniqueKeysWithValues: CueListViewController.columns.map { ($0.id, $0.width) })
        for id in CueListViewController.timeColumns {
            let c = try XCTUnwrap(outline.tableColumns.first { $0.identifier.rawValue == id })
            XCTAssertEqual(c.width, spec[id] ?? 0, accuracy: 1, "\(id) is back at its width")
        }
    }

    /// A time of nearly two hours (`h:mm:ss.cc`, the widest a time gets) is drawn whole in the time
    /// columns at the least width; they widen for it, and narrow again when it goes.
    func testAnHourLongTimeIsDrawnWholeAtTheLeastWidth() async throws {
        let wc = try await open(NSSize(width: 800, height: 800), show: "Nested")
        let window = try XCTUnwrap(wc.window)
        wc.setVisible(.sidebar, true)
        window.contentView?.layoutSubtreeIfNeeded()
        let shortWidth = try XCTUnwrap(outline.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("duration")))
            .width
        let added = await wc.editor.add(.wait, after: [])
        let wait = try XCTUnwrap(added)
        await assertEventually { wc.cueList.node(wait) != nil }
        let set = await wc.editor.setDuration(of: wait, text: "1:58:44")
        XCTAssertTrue(set)
        await assertEventually("the long time is shown") {
            let row = self.outline.row(forItem: wc.cueList.node(wait))
            let cell = self.outline.view(atColumn: 5, row: row, makeIfNecessary: true) as? CueCell
            return cell?.label.stringValue == "1:58:44.00"
        }
        window.contentView?.layoutSubtreeIfNeeded()
        let waitRow = outline.row(forItem: wc.cueList.node(wait))
        for id in ["duration", "postWait"] {
            let index = outline.column(withIdentifier: NSUserInterfaceItemIdentifier(id))
            let cell = try XCTUnwrap(outline.view(atColumn: index, row: waitRow, makeIfNecessary: true) as? CueCell)
            XCTAssertEqual(cell.label.stringValue, "1:58:44.00")
            XCTAssertLessThanOrEqual(
                cell.label.attributedStringValue.size().width, outline.tableColumns[index].width - 4,
                "\(id) draws 1:58:44.00 whole at the least width (\(outline.tableColumns[index].width) pt)")
        }
        let long = try XCTUnwrap(outline.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("duration"))).width
        XCTAssertGreaterThan(long, shortWidth, "the column widened for the long time")
        let short = await wc.editor.setDuration(of: wait, text: "7")
        XCTAssertTrue(short)
        await assertEventually("narrow again") {
            window.contentView?.layoutSubtreeIfNeeded()
            return self.outline.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("duration"))?.width
                == shortWidth
        }
    }

    /// A time column the operator dragged keeps its width at the least window width: the list scrolls
    /// sideways instead of taking the width back.
    func testADraggedTimeColumnKeepsItsWidthAtTheLeastWidth() async throws {
        let wc = try await open(NSSize(width: 800, height: 800), show: "Nested")
        let window = try XCTUnwrap(wc.window)
        wc.setVisible(.sidebar, true)
        outline.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("duration"))?.width = 200
        window.contentView?.layoutSubtreeIfNeeded()
        let duration = try XCTUnwrap(outline.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("duration")))
        XCTAssertEqual(duration.width, 200, accuracy: 0.5, "the dragged column keeps its width")
        XCTAssertTrue(try XCTUnwrap(outline.enclosingScrollView).hasHorizontalScroller, "the list scrolls sideways")
    }

    /// How many pixels `view` paints (its background is clear, so only text counts).
    private func inkedPixels(of view: NSView) -> Int {
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return -1 }
        view.cacheDisplay(in: view.bounds, to: rep)
        var count = 0
        for y in 0..<rep.pixelsHigh {
            for x in 0..<rep.pixelsWide where (rep.colorAt(x: x, y: y)?.alphaComponent ?? 0) > 0.05 { count += 1 }
        }
        return count
    }

    /// Flow: a cue selected in the middle of a long list, then the window made shorter (the width kept) until
    /// the list shows one row: that row is the selected cue.
    func testAShrunkListKeepsTheSelectedRowInView() async throws {
        let wc = try await open(NSSize(width: 1200, height: 900), show: "Nested")
        let window = try XCTUnwrap(wc.window)
        let target: ModelID = "00000000-0000-0000-0000-00000000021c"
        wc.cueList.selectAsUser([target])
        window.contentView?.layoutSubtreeIfNeeded()
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        let before = outline.rect(ofRow: outline.selectedRow)
        XCTAssertGreaterThan(before.minY, scroll.contentView.bounds.height / 2, "selected well down the list")
        window.setContentSize(NSSize(width: 1200, height: window.minSize.height))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(window.contentView?.frame.width, 1200, "only the height changed")
        let row = outline.rect(ofRow: outline.selectedRow)
        let visible = scroll.contentView.bounds
        XCTAssertEqual(outline.selectedRow, outline.row(forItem: wc.cueList.node(target)))
        XCTAssertGreaterThanOrEqual(row.minY, visible.minY - 0.5, "the selected row is not above the view")
        XCTAssertLessThanOrEqual(row.maxY, visible.maxY + 0.5, "the selected row is not below the view")
    }

    /// A list the operator scrolled away from the selected row stays where it is when the window shrinks.
    func testAShrunkListScrolledAwayFromTheSelectionIsLeftWhereItIs() async throws {
        let wc = try await open(NSSize(width: 1200, height: 900), show: "Nested")
        let window = try XCTUnwrap(wc.window)
        wc.cueList.selectAsUser(["00000000-0000-0000-0000-00000000021c"])
        window.contentView?.layoutSubtreeIfNeeded()
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        scroll.contentView.scroll(to: NSPoint(x: 0, y: -scroll.contentInsets.top))
        scroll.reflectScrolledClipView(scroll.contentView)
        window.contentView?.layoutSubtreeIfNeeded()
        let origin = scroll.contentView.bounds.origin
        XCTAssertGreaterThan(outline.rect(ofRow: outline.selectedRow).minY, scroll.contentView.bounds.maxY)
        window.setContentSize(NSSize(width: 1200, height: window.minSize.height))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(scroll.contentView.bounds.origin, origin, "the list was not pulled back to the selection")
    }

    /// Flow: renaming a deeply nested cue in place: the editor is wide enough to see what is typed, inside
    /// the list, and the typed text is kept.
    func testRenamingADeeplyNestedCueInPlaceShowsAUsableEditor() async throws {
        let wc = try await open(NSSize(width: 800, height: 800), show: "Nested")
        let window = try XCTUnwrap(wc.window)
        wc.setVisible(.sidebar, true)
        let deep: ModelID = "00000000-0000-0000-0000-000000000100"
        wc.cueList.selectAsUser([deep])
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(wc.cueList.beginCellEdit(deep, column: "name"))
        window.contentView?.layoutSubtreeIfNeeded()
        let editor = wc.cueList.cellEditor
        XCTAssertGreaterThanOrEqual(editor.frame.width, CueListViewController.nameEditorMinWidth)
        XCTAssertGreaterThanOrEqual(editor.frame.minX, 0)
        XCTAssertLessThanOrEqual(editor.frame.maxX, outline.bounds.maxX + 0.5, "inside the list")
        XCTAssertEqual(editor.stringValue, "Deep memo with a long name")
        XCTAssertTrue(editor.cell?.isScrollable ?? false, "a long name scrolls to the caret")
        XCTAssertGreaterThan(inkedPixels(of: editor), 0, "the editor draws the text")
    }

    /// The sidebar shown and dragged wide, so the columns overflow at the least window (they fit beside the
    /// default sidebar).
    private func widenedSidebar(_ wc: WorkspaceWindowController, width: CGFloat = 500) {
        wc.setVisible(.sidebar, true)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let across = wc.horizontalSplit.bounds.width - wc.horizontalSplit.dividerThickness
        wc.horizontalSplit.setPosition(across - width, ofDividerAt: 0)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
    }

    /// With scroll bars that always show (a Mac with a mouse), the list at the least window size keeps its
    /// one row clear: no scroller lies over it while the columns fit. Once they do not (the sidebar shown
    /// at the least width), the sideways scroller is there to reach them.
    func testWithScrollBarsAlwaysShownNoScrollerCoversTheRowAtTheLeastWindowSize() async throws {
        let wc = try await open(NSSize(width: 1200, height: 800))
        let window = try XCTUnwrap(wc.window)
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        scroll.scrollerStyle = .legacy
        window.setContentSize(window.minSize)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(wc.isVisible(.inspector))
        func shownScrollers() -> [NSScroller] {
            scroll.subviews.compactMap { $0 as? NSScroller }.filter { !$0.isHiddenOrHasHiddenAncestor }
        }
        for cue in [H.radio, H.intro] {
            wc.cueList.selectAsUser([cue])
            outline.scrollRowToVisible(outline.selectedRow)
            window.contentView?.layoutSubtreeIfNeeded()
            let row = outline.convert(outline.rect(ofRow: outline.selectedRow), to: nil)
            let list = scroll.convert(scroll.bounds, to: nil)
            XCTAssertGreaterThanOrEqual(row.minY, list.minY - 0.5, "the selected row is inside the list")
            // The vertical scroller stands at the list's right edge, beside the cells: only one lying
            // across the row (wider than tall) covers it.
            for scroller in shownScrollers() {
                let at = scroller.convert(scroller.bounds, to: nil)
                let across = at.width > at.height && at.intersects(row.insetBy(dx: 0, dy: 0.5))
                XCTAssertFalse(across, "a scroller at \(at) lies over the selected row at \(row)")
            }
            XCTAssertFalse(scroll.hasHorizontalScroller, "no sideways scroller while the columns fit")
        }
        // The columns no longer fit: the sideways scroller reaches the last one.
        widenedSidebar(wc)
        window.contentView?.layoutSubtreeIfNeeded()
        let last = outline.rect(ofColumn: outline.numberOfColumns - 1)
        XCTAssertGreaterThan(last.maxX, scroll.contentView.bounds.maxX, "the columns are wider than the list")
        XCTAssertTrue(scroll.hasHorizontalScroller, "the sideways scroller is back")
        wc.setVisible(.sidebar, false)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertFalse(scroll.hasHorizontalScroller, "and gone again once they fit")
    }

    /// Flow: scroll bars always shown, the least window, inspector and sidebar shown (so the columns
    /// overflow and the sideways scroller is on), a cue playing: the selected row is whole in the list
    /// between the header and the scroller. Reached by shrinking the window with the sidebar shown, and by
    /// showing the sidebar in a window already at its least size.
    func testWithScrollBarsAlwaysShownAndTheSidewaysScrollerOnTheSelectedRowIsWholeAboveIt() async throws {
        let wc = try await open(NSSize(width: 1200, height: 800), playing: [H.intro])
        let window = try XCTUnwrap(wc.window)
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        let header = try XCTUnwrap(outline.headerView)
        scroll.scrollerStyle = .legacy
        func least() {
            window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
            window.contentView?.layoutSubtreeIfNeeded()
        }
        func check(_ what: String) throws {
            XCTAssertTrue(wc.isVisible(.inspector), what)
            XCTAssertTrue(scroll.hasHorizontalScroller, "\(what): the sideways scroller is on")
            let scroller = try XCTUnwrap(scroll.horizontalScroller)
            XCTAssertFalse(scroller.isHiddenOrHasHiddenAncestor, what)
            let row = outline.convert(outline.rect(ofRow: outline.selectedRow), to: nil)
            let head = header.convert(header.bounds, to: nil)
            let at = scroller.convert(scroller.bounds, to: nil)
            XCTAssertLessThanOrEqual(row.maxY, head.minY + 0.5, "\(what): the selected row is below the header")
            XCTAssertGreaterThanOrEqual(row.minY, at.maxY - 0.5, "\(what): and above the scroller \(at), row \(row)")
        }
        for cue in [H.radio, H.intro] {
            wc.cueList.selectAsUser([cue])
            widenedSidebar(wc)
            window.setContentSize(NSSize(width: 1200, height: 800))
            window.contentView?.layoutSubtreeIfNeeded()
            outline.scrollRowToVisible(outline.numberOfRows - 1)
            least()
            try check("shrunk to the least size, cue \(cue)")
            // The sidebar shown in a window already at its least size.
            wc.setVisible(.sidebar, false)
            window.contentView?.layoutSubtreeIfNeeded()
            outline.scrollRowToVisible(outline.selectedRow)
            XCTAssertFalse(scroll.hasHorizontalScroller, "the columns fit without the sidebar")
            widenedSidebar(wc)
            window.contentView?.layoutSubtreeIfNeeded()
            try check("sidebar shown at the least size, cue \(cue)")
        }
    }

    /// Scroll bars that show only while scrolling reserve no room: at the least window size, idle, the
    /// list has no inset below its rows and the scroller is the overlay kind that draws nothing until
    /// the list scrolls, so nothing covers the one row.
    func testWithScrollBarsShownWhileScrollingNothingIsDrawnOverTheRowAtTheLeastWindowSize() async throws {
        let wc = try await open(NSSize(width: 1200, height: 800))
        let window = try XCTUnwrap(wc.window)
        let scroll = try XCTUnwrap(outline.enclosingScrollView)
        scroll.scrollerStyle = .overlay
        widenedSidebar(wc)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        window.contentView?.layoutSubtreeIfNeeded()
        wc.cueList.selectAsUser([H.radio])
        outline.scrollRowToVisible(outline.selectedRow)
        window.contentView?.layoutSubtreeIfNeeded()
        let scroller = try XCTUnwrap(scroll.horizontalScroller)
        XCTAssertEqual(scroll.scrollerStyle, .overlay)
        XCTAssertTrue(type(of: scroller).isCompatibleWithOverlayScrollers, "the scroller is the overlay kind")
        XCTAssertEqual(scroll.contentView.contentInsets.bottom, 0, "no room is kept below the rows")
        XCTAssertEqual(scroll.contentView.frame.height, scroll.frame.height, accuracy: 0.5)
        let row = outline.convert(outline.rect(ofRow: outline.selectedRow), to: nil)
        let head = try XCTUnwrap(outline.headerView).convert(try XCTUnwrap(outline.headerView).bounds, to: nil)
        let list = scroll.convert(scroll.bounds, to: nil)
        XCTAssertLessThanOrEqual(row.maxY, head.minY + 0.5, "the row is below the header")
        XCTAssertGreaterThanOrEqual(row.minY, list.minY - 0.5, "and whole above the list's lower edge")
    }

    /// The columns wider than the list (the least width with the sidebar shown) and the list scrolled
    /// sideways with the wheel: the header moves with the rows, each title over its column. Widened until
    /// the columns fit, the list is back at its left edge (the playhead's pointer whole) with no scroller.
    /// Seen with scroll bars that show only while scrolling and with ones that always show (a Mac with a
    /// mouse), whichever this Mac has.
    func testAListScrolledSidewaysKeepsItsTitlesOverTheirColumnsAndComesBackToItsEdgeOnceTheyFit()
        async throws
    {
        for style in [NSScroller.Style.overlay, .legacy] {
            self.wc?.window?.close()
            let wc = try await open(NSSize(width: 1200, height: 800))
            let bars = style == .legacy ? "scroll bars always shown" : "scroll bars shown while scrolling"
            let window = try XCTUnwrap(wc.window)
            let scroll = try XCTUnwrap(outline.enclosingScrollView)
            let header = try XCTUnwrap(outline.headerView)
            scroll.scrollerStyle = style
            window.setContentSize(window.minSize)
            wc.setVisible(.sidebar, true)
            // A time column dragged wider: with the sidebar open the columns no longer fit.
            outline.tableColumn(withIdentifier: NSUserInterfaceItemIdentifier("duration"))?.width = 200
            window.contentView?.layoutSubtreeIfNeeded()
            XCTAssertEqual(scroll.scrollerStyle, style, bars)
            func titlesOverColumns(_ what: String) {
                for column in 0..<outline.numberOfColumns {
                    let cells = outline.convert(outline.rect(ofColumn: column), to: nil)
                    let title = header.convert(header.headerRect(ofColumn: column), to: nil)
                    XCTAssertEqual(
                        title.minX, cells.minX, accuracy: 0.5, "\(bars), \(what): column \(column)'s title")
                }
            }
            // The list scrolled sideways by `dx` points, as a wheel does: the clip view moved and the scroll
            // view told, within the range the clip view itself allows (which counts a scroll bar that
            // always shows as an inset, so the last column can scroll clear of it). (A synthetic wheel
            // event failed to scroll on a runner while it did here, so the event's routing is not what
            // this test is about.)
            func wheel(_ dx: Int32) throws {
                let clip = scroll.contentView
                var to = clip.bounds
                to.origin.x -= CGFloat(dx)
                scroll.scroll(clip, to: clip.constrainBoundsRect(to).origin)
                window.contentView?.layoutSubtreeIfNeeded()
            }
            // How far the columns reach past the list the operator sees. A scroll bar that always shows
            // stands over the right edge of the list's area, and the columns scroll clear of it: the list
            // seen ends at the bar, not at the area's edge.
            func overflow() -> CGFloat {
                let area = scroll.contentView.frame
                var seen = area.width
                if style == .legacy, let bar = scroll.verticalScroller, !bar.isHidden, bar.frame.intersects(area) {
                    seen = bar.frame.minX - area.minX
                }
                return max(0, outline.frame.width - seen)
            }
            XCTAssertTrue(scroll.hasHorizontalScroller, "\(bars): the columns are wider than the list")
            try wheel(-60)
            XCTAssertEqual(scroll.contentView.bounds.minX, 60, accuracy: 0.5, "\(bars): scrolled sideways")
            titlesOverColumns("scrolled 60 points")
            try wheel(-2000)
            XCTAssertEqual(
                scroll.contentView.bounds.minX, overflow(), accuracy: 0.5,
                "\(bars): scrolled to the far right, the last column at the list's right edge")
            titlesOverColumns("scrolled to the far right")
            // Wider step by step: the last column stays at the list's right edge, neither pulled away from
            // it nor left under the scroll bar, and the list is at its left edge once the columns fit.
            var width = window.minSize.width
            while scroll.hasHorizontalScroller, width < 1600 {
                width += 25
                window.setContentSize(NSSize(width: width, height: window.minSize.height))
                window.contentView?.layoutSubtreeIfNeeded()
                XCTAssertEqual(
                    scroll.contentView.bounds.minX, overflow(), accuracy: 0.5,
                    "\(bars), at \(width): scrolled by what the columns overflow the list")
                titlesOverColumns("at width \(width)")
            }
            XCTAssertFalse(scroll.hasHorizontalScroller, "\(bars): the columns fit at \(width)")
            XCTAssertEqual(overflow(), 0, "\(bars): no column reaches past the list")
            XCTAssertEqual(scroll.contentView.bounds.minX, 0, "\(bars): the list is back at its left edge")
            XCTAssertEqual(header.superview?.bounds.minX ?? -1, 0, "\(bars): and its header")
        }
    }
}

// MARK: List tools: toolbar drag, Renumber, Delete Numbers, Load to Time, menus (#638)

/// What a drag from the cue-type toolbar looks like to the cue list: a pasteboard carrying the item the
/// button hands out. (A real drag needs a real mouse; the list's own validate and accept methods run
/// as AppKit calls them.)
@MainActor
final class ToolbarDrag: NSObject, @MainActor NSDraggingInfo {
    let draggingPasteboard: NSPasteboard
    let draggingSource: Any?
    var draggingLocation: NSPoint
    var draggingDestinationWindow: NSWindow?
    /// What the source allows, less what the keys held take away.
    var draggingSourceOperationMask: NSDragOperation = .copy
    init(_ item: NSPasteboardItem, from source: Any? = nil, at location: NSPoint = .zero) {
        draggingSource = source
        draggingLocation = location
        draggingPasteboard = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        draggingPasteboard.clearContents()
        draggingPasteboard.writeObjects([item])
        super.init()
    }
    /// Files and folders as Finder drags them.
    convenience init(files: [URL], at location: NSPoint = .zero) {
        self.init(NSPasteboardItem(), at: location)
        draggingPasteboard.clearContents()
        draggingPasteboard.writeObjects(files.map { $0 as NSURL })
    }
    var draggedImageLocation: NSPoint { .zero }
    var draggedImage: NSImage? { nil }
    var draggingSequenceNumber: Int { 1 }
    var draggingFormation: NSDraggingFormation = .default
    var animatesToDestination = false
    var numberOfValidItemsForDrop = 1
    var springLoadingHighlight: NSSpringLoadingHighlight { .none }
    func slideDraggedImage(to screenPoint: NSPoint) {}
    func enumerateDraggingItems(
        options enumOpts: NSDraggingItemEnumerationOptions, for view: NSView?, classes classArray: [AnyClass],
        searchOptions: [NSPasteboard.ReadingOptionKey: Any],
        using block: @escaping (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void
    ) {}
    func resetSpringLoading() {}
}

extension PlayheadFlowTests {
    /// Every item of the menu bar's menus and their submenus (File > Show Files holds Show in Finder).
    private var listMenuItems: [NSMenuItem] {
        func all(_ items: [NSMenuItem]) -> [NSMenuItem] {
            items + items.compactMap(\.submenu).flatMap { all($0.items) }
        }
        return all(MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items))
    }

    private func menuItem(_ action: Selector) throws -> NSMenuItem {
        try XCTUnwrap(listMenuItems.first { $0.action == action }, "\(action)")
    }

    private func cellText(_ id: ModelID, _ column: String) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        guard row >= 0, col >= 0, let cell = ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell
        else { return nil }
        return cell.label.stringValue
    }

    private var listDelegate: AppDelegate {
        let delegate = AppDelegate()
        delegate.appController = app
        return delegate
    }

    private func sheetField(_ id: String, in view: NSView) -> NSTextField? {
        if let f = view as? NSTextField, f.accessibilityIdentifier() == id { return f }
        return view.subviews.lazy.compactMap { self.sheetField(id, in: $0) }.first
    }

    private func toolbarItem(_ kind: NewCueKind) throws -> NSPasteboardItem {
        for (g, group) in CueToolbarView.kinds.enumerated() {
            if let s = group.firstIndex(where: { $0 == kind }) {
                return try XCTUnwrap(wc.cueToolbar.dragItem(group: g, segment: s))
            }
        }
        throw XCTSkip("no toolbar button for \(kind)")
    }

    /// The cue's length from its file.
    private func length(_ id: ModelID) async throws -> Double {
        await assertEventually("the file was read") { self.store.mediaDurations[id]?.file != nil }
        return try XCTUnwrap(store.mediaDurations[id]?.file)
    }

    // MARK: Toolbar drag

    /// The drop logic behind the toolbar drag (the drag itself, with a real mouse, is the UI test of
    /// the same flow): each place proposed is taken, the cue is made where it is dropped, and dropped
    /// in an open group it is the group's child.
    func testAToolbarKindDroppedOnTheListIsMadeAtThePlaceProposed() async throws {
        try await threeCues()
        let outline = wc.cueList.outlineView
        let drag = ToolbarDrag(try toolbarItem(.memo))
        for index in [3, 1] {
            XCTAssertEqual(
                wc.cueList.outlineView(outline, validateDrop: drag, proposedItem: nil, proposedChildIndex: index),
                .copy, "\(index)")
        }
        XCTAssertTrue(wc.cueList.outlineView(outline, acceptDrop: drag, item: nil, childIndex: 1))
        await assertEventually("a Memo cue where it was dropped") {
            self.wc.cueList.roots.count == 4 && self.wc.cueList.roots[1].cue.kindType == "memo"
        }
        XCTAssertEqual(
            wc.cueList.roots.map(\.id).filter { self.cues.contains($0) }, cues, "the others keep their order")

        // Into a group: dropped inside it, the cue is its child.
        let addedGroup = await wc.editor.add(.group, after: [])
        let group = try XCTUnwrap(addedGroup)
        await assertEventually { self.wc.cueList.node(group) != nil }
        let node = try XCTUnwrap(wc.cueList.node(group))
        outline.expandItem(node)
        let into = ToolbarDrag(try toolbarItem(.wait))
        XCTAssertEqual(
            wc.cueList.outlineView(outline, validateDrop: into, proposedItem: node, proposedChildIndex: 0), .copy)
        XCTAssertTrue(wc.cueList.outlineView(outline, acceptDrop: into, item: node, childIndex: 0))
        await assertEventually("the Wait cue joined the group") {
            self.wc.cueList.node(group)?.children.map(\.cue.kindType) == ["wait"]
        }
    }

    func testAToolbarButtonCannotBeDraggedInShowMode() async throws {
        try await threeCues()
        wc.setShowMode(true)
        await assertEventually { self.wc.isShowMode }
        XCTAssertNil(wc.cueToolbar.dragItem(group: 5, segment: 10))
        let drag = ToolbarDrag(NSPasteboardItem())
        drag.draggingPasteboard.clearContents()
        let item = NSPasteboardItem()
        item.setString(NewCueKind.memo.rawValue, forType: CueToolbarView.dragType)
        let hostile = ToolbarDrag(item)
        XCTAssertEqual(
            wc.cueList.outlineView(
                wc.cueList.outlineView, validateDrop: hostile, proposedItem: nil, proposedChildIndex: 0), [])
        XCTAssertFalse(wc.cueList.outlineView(wc.cueList.outlineView, acceptDrop: hostile, item: nil, childIndex: 0))
        XCTAssertEqual(wc.cueList.roots.count, 3)
    }

    // MARK: Renumber and Delete Numbers

    func testRenumberWithAPrefixAndSuffixSkipsANumberUsedElsewhere() async throws {
        try await threeCues()
        let added = await wc.editor.addFiles(try tempFiles(["4.wav"]), parent: nil, index: 3)
        let extra = try XCTUnwrap(added.first)
        let renamed = await wc.editor.setCell("number", of: extra, text: "Test-11bak")
        XCTAssertTrue(renamed)
        await assertEventually { self.store.model?.cue(extra)?.number == "Test-11bak" }
        wc.cueList.select(Array(cues))
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        wc.promptRenumber()
        await assertEventually("the dialog") { window.attachedSheet != nil }
        let sheet = try XCTUnwrap(window.attachedSheet)
        let view = try XCTUnwrap(sheet.contentView)
        try XCTUnwrap(sheetField("renumber-start", in: view)).stringValue = "10"
        try XCTUnwrap(sheetField("renumber-increment", in: view)).stringValue = "1"
        try XCTUnwrap(sheetField("renumber-prefix", in: view)).stringValue = "Test-"
        try XCTUnwrap(sheetField("renumber-suffix", in: view)).stringValue = "bak"
        window.endSheet(sheet, returnCode: .alertFirstButtonReturn)
        await assertEventually("renumbered") { self.store.model?.cue(self.cues[2])?.number == "Test-13bak" }
        XCTAssertEqual(
            cues.map { self.store.model?.cue($0)?.number }, ["Test-10bak", "Test-12bak", "Test-13bak"],
            "the number cue 4 already has is stepped over")
        XCTAssertEqual(cellText(cues[1], "number"), "Test-12bak")
        XCTAssertEqual(store.model?.cue(extra)?.number, "Test-11bak")
    }

    func testDeleteNumbersEmptiesTheSelectedCuesNumbersAndLeavesTheirTargetsAlone() async throws {
        try await threeCues()
        let addedFade = await wc.editor.add(.fade, after: [cues[0]])
        let fade = try XCTUnwrap(addedFade)
        await assertEventually { self.store.model?.cue(fade)?.raw["kind"]?["target"]?.stringValue == self.cues[0].raw }
        let numbersBefore = [cues[2]].map { self.store.model?.cue($0)?.number }
        wc.cueList.select([cues[0], fade])
        listDelegate.deleteNumbers(nil)
        await assertEventually("the selected numbers are empty") {
            self.store.model?.cue(self.cues[0])?.number == nil && self.store.model?.cue(fade)?.number == nil
        }
        XCTAssertEqual(cellText(cues[0], "number"), "")
        XCTAssertEqual(
            store.model?.cue(fade)?.raw["kind"]?["target"]?.stringValue, cues[0].raw, "the fade still targets the cue")
        XCTAssertEqual([cues[2]].map { self.store.model?.cue($0)?.number }, numbersBefore, "other cues keep theirs")
        XCTAssertNotNil(store.model?.cue(cues[1])?.number)
    }

    // MARK: Load to Time

    func testLoadToTimeCyclesTheBarOpenThenTheFieldThenClosedWithTheListFocused() async throws {
        try await threeCues()
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        XCTAssertTrue(wc.loadBar.isHidden)
        let delegate = listDelegate
        delegate.loadToTime(nil)
        XCTAssertFalse(wc.loadBar.isHidden, "the bar is up")
        XCTAssertTrue(wc.cueToolbar.isHidden, "in the cue-type row's place")
        XCTAssertFalse(wc.loadBar.fieldHasFocus, "the cursor is not in the field yet")
        XCTAssertTrue(wc.loadBar.slider.superview != nil && wc.loadBar.field.superview != nil)
        delegate.loadToTime(nil)
        XCTAssertTrue(wc.loadBar.fieldHasFocus, "the cursor moved into the field")
        delegate.loadToTime(nil)
        XCTAssertTrue(wc.loadBar.isHidden)
        XCTAssertFalse(wc.cueToolbar.isHidden, "the cue-type row is back")
        XCTAssertTrue(window.firstResponder === wc.cueList.outlineView, "the list has the focus")
    }

    func testATimeTypedOrTheSliderDraggedLoadsTheStandingByCueAndItsRowShowsIt() async throws {
        try await threeCues()
        let cue = cues[0]
        let total = try await length(cue)
        wc.toggleLoadToTime()
        await assertEventually("the slider spans the cue") {
            self.wc.loadBar.slider.isEnabled && abs(self.wc.loadBar.slider.maxValue - total) < 0.01
        }
        // A time typed.
        let at = (total / 2 * 100).rounded() / 100
        wc.loadBar.field.stringValue = CueTime.format(at)
        XCTAssertTrue(
            wc.loadBar.control(
                wc.loadBar.field, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:))))
        await assertEventually("loaded there") {
            self.store.cueStates[cue]?.state == .loaded && abs((self.store.loadedAt[cue]?.time ?? -1) - at) < 0.02
        }
        await assertEventually("the row shows it") { self.cellText(cue, "duration") == CueTime.running(at) }
        XCTAssertNil(store.loadedAt[cues[1]], "only the standing-by cue was loaded")
        // GO starts from there.
        try await space()
        await assertEventually("playing from the loaded time") {
            (self.store.progress[cue]?.position ?? 0) >= at - 0.01
        }
        // Back from the end, with the slider let go elsewhere first.
        try await engine.advance(seconds: total)
        await sync()
        wc.cueList.selectAsUser([cues[1]])
        let other = try await length(cues[1])
        wc.loadBar.field.stringValue = "-0.2"
        XCTAssertTrue(
            wc.loadBar.control(
                wc.loadBar.field, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:))))
        await assertEventually("loaded 0.2 s before the end") {
            abs((self.store.loadedAt[self.cues[1]]?.time ?? -1) - (other - 0.2)) < 0.02
        }
        // The slider.
        wc.loadBar.slider.doubleValue = 0.3
        let slider = wc.loadBar.slider
        XCTAssertTrue(slider.sendAction(slider.action, to: slider.target))
        try await play(0.1)
        await assertEventually("the slider loaded it: \(String(describing: self.store.loadedAt[self.cues[1]]))") {
            abs((self.store.loadedAt[self.cues[1]]?.time ?? -1) - 0.3) < 0.02
        }
        XCTAssertEqual(wc.loadBar.field.stringValue, CueTime.format(0.3), "the field follows the slider")
    }

    func testLoadToTimeAnswersABadTimeWithANoticeAndSendsNothing() async throws {
        try await threeCues()
        wc.toggleLoadToTime()
        var sent: [TransportAction] = []
        wc.onCueAction = { sent.append($0) }
        for bad in ["", "abc", "1:75", "--3"] {
            wc.loadBar.field.stringValue = bad
            XCTAssertEqual(wc.applyLoadTime(bad, to: cues[0]), loc("cue.prompt.badTime"), bad)
            XCTAssertEqual(wc.loadBar.field.stringValue, "", "\(bad): nothing was loaded yet, so the field empties")
        }
        XCTAssertEqual(sent, [])
        // After a time was loaded, text that is not a time goes back to it.
        wc.loadBar.field.stringValue = "0.5"
        XCTAssertNil(wc.applyLoadTime("0.5", to: cues[0]))
        wc.loadBar.field.stringValue = "soon"
        XCTAssertEqual(wc.applyLoadTime("soon", to: cues[0]), loc("cue.prompt.badTime"))
        XCTAssertEqual(wc.loadBar.field.stringValue, "0.5")
        XCTAssertEqual(sent, [.load(cue: cues[0], at: 0.5)])
    }

    /// Flow: the standing-by cue auto-follows into the next: the slider spans both, a time past the
    /// first cue's end loads the second that far into it and its row shows it, and a negative time
    /// counts back from the end of both, the knob with it.
    func testATimeTypedLoadsTheStandingBySequenceAndEachRowShowsIt() async throws {
        try await threeCues()
        let first = try await length(cues[0])
        let second = try await length(cues[1])
        await wc.editor.setContinue(of: cues[0], to: "auto_follow")
        await assertEventually {
            self.store.model?.cue(self.cues[0])?.raw["continue_mode"]?.stringValue == "auto_follow"
        }
        wc.toggleLoadToTime()
        await assertEventually("the slider spans the sequence: \(self.wc.loadBar.slider.maxValue)") {
            self.wc.loadBar.slider.isEnabled && abs(self.wc.loadBar.slider.maxValue - (first + second)) < 0.01
        }
        let into = 0.3
        let at = ((first + into) * 100).rounded() / 100
        wc.loadBar.field.stringValue = CueTime.format(at)
        XCTAssertTrue(
            wc.loadBar.control(
                wc.loadBar.field, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:))))
        try await play(0.1)
        await assertEventually("the second cue is loaded into its time") {
            self.store.cueStates[self.cues[1]]?.state == .loaded
                && abs((self.store.loadedAt[self.cues[1]]?.time ?? -1) - (at - first)) < 0.02
        }
        await assertEventually("its row shows it") {
            self.cellText(self.cues[1], "duration") == CueTime.running(self.store.loadedAt[self.cues[1]]?.time ?? -1)
        }
        XCTAssertEqual(store.cueStates[cues[0]]?.state, .loaded)
        XCTAssertEqual(cellText(cues[0], "duration"), CueTime.running(first), "the first stands at its end")
        XCTAssertNil(store.loadedAt[cues[2]], "the third is not in the sequence")
        // Back from the end of the whole sequence: 0.2 s before the second cue's end.
        wc.loadBar.field.stringValue = "-0.2"
        XCTAssertTrue(
            wc.loadBar.control(
                wc.loadBar.field, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:))))
        try await play(0.1)
        await assertEventually(
            "loaded 0.2 s before the end of the sequence: \(String(describing: self.store.loadedAt[self.cues[1]]))"
        ) {
            abs((self.store.loadedAt[self.cues[1]]?.time ?? -1) - (second - 0.2)) < 0.02
        }
        XCTAssertEqual(
            wc.loadBar.slider.doubleValue, wc.loadBar.slider.maxValue - 0.2, accuracy: 0.001, "the knob follows")
    }

    /// Flow: a Wait, a Fade and a Group loaded to a time each show it in their row's Duration cell.
    func testAWaitFadeOrGroupLoadedToATimeShowsItInItsRow() async throws {
        try await threeCues()
        var made: [ModelID] = []
        for kind in [NewCueKind.wait, .fade, .group] {
            let added = await wc.editor.add(kind, after: [])
            made.append(try XCTUnwrap(added, "\(kind)"))
        }
        await assertEventually { made.allSatisfy { self.wc.cueList.node($0) != nil } }
        let added = await wc.editor.add(.wait, after: [])
        let child = try XCTUnwrap(added)
        await assertEventually { self.wc.cueList.node(child) != nil }
        for id in made.prefix(2) + [child] {
            let set = await wc.editor.setDuration(of: id, text: "10")
            XCTAssertTrue(set)
        }
        await wc.editor.move([child], to: made[2], at: 0)
        await assertEventually("the Group is as long as its Wait") { self.store.shownTimes[made[2]]?.length == 10 }
        // A Fade with a target and a level to fade, so it is not broken.
        let fade = made[1]
        await wc.editor.setProperty(.target(cues[0]), of: [fade])
        let levels = JSONValue.object(["master_db": .double(-6), "output_db": .array([]), "crosspoints": .array([])])
        await wc.editor.setProperty(.kindFields(["levels": levels]), of: [fade])
        await assertEventually("the Fade can play") { self.store.problems[fade] == nil }
        wc.toggleLoadToTime()
        for id in made {
            wc.cueList.setPlayhead(id)
            await assertEventually("standing by") { self.wc.standingByCue == id }
            wc.loadBar.field.stringValue = "4"
            XCTAssertTrue(
                wc.loadBar.control(
                    wc.loadBar.field, textView: NSTextView(), doCommandBy: #selector(NSResponder.insertNewline(_:))))
            try await play(0.1)
            await assertEventually("\(id) shows its time: \(String(describing: self.cellText(id, "duration")))") {
                self.store.cueStates[id]?.state == .loaded && self.cellText(id, "duration") == CueTime.running(4)
            }
        }
    }

    /// The knob stands at a negative time counted back from the slider's end, is placed again for a new
    /// span, and rests at the start while no span is known (the slider is off).
    func testTheLoadBarsKnobFollowsANegativeTimeAndRestsAtTheStartWithNoSpan() {
        let bar = LoadTimeBarView(frame: .zero)
        bar.setLength(10)
        bar.field.stringValue = "-2"
        bar.show(loaded: -2)
        XCTAssertEqual(bar.slider.doubleValue, 8, accuracy: 0.001)
        bar.setLength(12)
        XCTAssertEqual(bar.slider.doubleValue, 10, accuracy: 0.001)
        bar.setLength(nil)
        XCTAssertFalse(bar.slider.isEnabled)
        XCTAssertEqual(bar.slider.doubleValue, 0)
    }

    /// While a cue plays the masthead syncs on every progress tick; the bar asks the engine for its
    /// span only when the standing-by cue, the model or a media length changes.
    func testTheLoadBarAsksForItsSpanOnlyWhenTheCueOrTheModelChanges() async throws {
        try await threeCues()
        let first = try await length(cues[0])
        wc.toggleLoadToTime()
        await assertEventually {
            self.wc.loadBar.slider.isEnabled && abs(self.wc.loadBar.slider.maxValue - first) < 0.01
        }
        let asked = wc.loadTime.spanAsked
        // Cue 3 plays: progress ticks, the standing-by cue stays.
        wc.cueList.setPlayhead(cues[2])
        await assertEventually { self.wc.standingByCue == self.cues[2] }
        let onThird = wc.loadTime.spanAsked
        XCTAssertEqual(onThird, asked + 1, "a new standing-by cue is asked about once")
        _ = await store.transport(.start(cue: cues[0]))
        try await play(0.5)
        await assertEventually("cue 1 plays") { self.store.progress[self.cues[0]] != nil }
        try await play(0.5)
        XCTAssertEqual(wc.loadTime.spanAsked, onThird, "progress ticks ask nothing")
        // An edit asks again.
        await wc.editor.setContinue(of: cues[2], to: "auto_continue")
        await assertEventually("the edit asks again") { self.wc.loadTime.spanAsked == onThird + 1 }
    }

    /// The bar follows the playhead: another standing-by cue clears the time and the slider spans that cue.
    func testTheLoadBarStartsAfreshForANewStandingByCue() async throws {
        try await threeCues()
        let first = try await length(cues[0])
        wc.toggleLoadToTime()
        await assertEventually {
            self.wc.loadBar.slider.isEnabled && abs(self.wc.loadBar.slider.maxValue - first) < 0.01
        }
        wc.loadBar.field.stringValue = "0.5"
        XCTAssertNil(wc.applyLoadTime("0.5", to: cues[0]))
        XCTAssertEqual(wc.loadBar.slider.doubleValue, 0.5, accuracy: 0.001)
        let added = await wc.editor.add(.wait, after: [])
        let wait = try XCTUnwrap(added)
        await assertEventually { self.wc.cueList.node(wait) != nil }
        let set = await wc.editor.setDuration(of: wait, text: "7")
        XCTAssertTrue(set)
        wc.cueList.setPlayhead(wait)
        await assertEventually("the slider spans the Wait") { abs(self.wc.loadBar.slider.maxValue - 7) < 0.01 }
        XCTAssertEqual(wc.loadBar.field.stringValue, "", "the last cue's time is gone")
        XCTAssertEqual(wc.loadBar.slider.doubleValue, 0)
    }

    func testInShowModeTheListToolsAndLoadToTimeAreOff() async throws {
        try await threeCues()
        let numbers = cues.map { self.store.model?.cue($0)?.number }
        wc.setShowMode(true)
        await assertEventually { self.wc.isShowMode }
        let delegate = listDelegate
        XCTAssertFalse(delegate.validateMenuItem(try menuItem(#selector(AppDelegate.renumberCues(_:)))))
        XCTAssertFalse(delegate.validateMenuItem(try menuItem(#selector(AppDelegate.deleteNumbers(_:)))))
        wc.promptRenumber()
        XCTAssertNil(wc.window?.attachedSheet, "Renumber opens nothing")
        wc.cueList.select([cues[0]])
        delegate.deleteNumbers(nil)
        await sync()
        XCTAssertEqual(cues.map { self.store.model?.cue($0)?.number }, numbers, "Delete Numbers did nothing")
        XCTAssertNil(wc.cueToolbar.dragItem(group: 0, segment: 0), "the toolbar drag is off")
        // Load to Time is off too, as Find is.
        XCTAssertFalse(delegate.validateMenuItem(try menuItem(#selector(AppDelegate.loadToTime(_:)))))
        delegate.loadToTime(nil)
        wc.toggleLoadToTime()
        XCTAssertTrue(wc.loadBar.isHidden, "the action does nothing in Show Mode")
        XCTAssertFalse(wc.loadTime.isOpen)
        wc.setShowMode(false)
        await assertEventually { !self.wc.isShowMode }
        XCTAssertTrue(delegate.validateMenuItem(try menuItem(#selector(AppDelegate.loadToTime(_:)))))
    }

    func testEnteringShowModeClosesAnOpenLoadToTimeBar() async throws {
        try await threeCues()
        wc.toggleLoadToTime()
        XCTAssertFalse(wc.loadBar.isHidden)
        wc.setShowMode(true)
        await assertEventually { self.wc.isShowMode }
        XCTAssertTrue(wc.loadBar.isHidden, "the bar is put away")
        XCTAssertFalse(wc.loadTime.isOpen)
    }

    /// Flow: GO on the last cue moves the playhead off the end of the list; a GO with no cue at the playhead
    /// does nothing, and the Warnings list and its count stay as they were.
    func testAGoPastTheEndOfTheListLeavesTheWarningsUnchanged() async throws {
        try await threeCues()
        click(cues[2])
        try await assertAllOn(cues[2])
        try await space()
        await assertEventually("the playhead is past the end") { self.store.playheads[self.list] == nil }
        let rows = WarningRows.make(store: store).count
        let listed = store.runtimeWarnings.count
        let before = goes()
        try await space()
        XCTAssertEqual(goes(), before + 1, "the GO was sent and answered")
        XCTAssertEqual(store.runtimeWarnings.count, listed)
        XCTAssertEqual(WarningRows.make(store: store).count, rows)
    }

    // MARK: Select Cue

    private func buttons(in view: NSView) -> [NSButton] {
        (view as? NSButton).map { [$0] } ?? view.subviews.flatMap { buttons(in: $0) }
    }

    /// The sheet of a prompt (Select Cue or Move Playhead to Cue), once it is up.
    private func cueSheet(movePlayhead: Bool) async throws -> NSWindow {
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        wc.promptCue(movePlayhead: movePlayhead)
        await assertEventually("the sheet") { window.attachedSheet != nil }
        return try XCTUnwrap(window.attachedSheet)
    }

    /// Flow: View > Select Cue: the sheet has a cue-number field, one Select Cue button under it and
    /// Select Playhead under a rule (Command-P), and no Cancel button; typing a number and pressing the button
    /// selects that cue.
    func testTheSelectCueSheetHasNoCancelButtonAndSelectsTheNumberTyped() async throws {
        try await threeCues()
        let sheet = try await cueSheet(movePlayhead: false)
        let view = try XCTUnwrap(sheet.contentView)
        let titles = buttons(in: view).map(\.title)
        XCTAssertEqual(
            Set(titles.filter { !$0.isEmpty }), [loc("menu.view.selectCue.ok"), loc("cue.prompt.playhead")])
        XCTAssertEqual(titles.filter { !$0.isEmpty }.count, 2, "no Cancel button")
        let field = try XCTUnwrap(sheetField(AX.cuePromptField, in: view))
        let number = try XCTUnwrap(store.model?.cue(cues[2])?.number)
        field.stringValue = number
        try pressReturn(in: sheet)
        await assertEventually("that cue is selected") { self.wc.cueList.selectedIDs() == [self.cues[2]] }
        XCTAssertNil(wc.window?.attachedSheet)
    }

    /// Return in the prompt, as the operator presses it: the sheet takes key (a headless or backgrounded
    /// test host leaves it unkeyed, and a window that is not key does not answer key equivalents), and
    /// the key goes to the window's default button, which must be the prompt's one button.
    private func pressReturn(in sheet: NSWindow, file: StaticString = #filePath, line: UInt = #line) throws {
        sheet.makeKeyAndOrderFront(nil)
        let view = try XCTUnwrap(sheet.contentView)
        let ok = try XCTUnwrap(buttons(in: view).first { $0.accessibilityIdentifier() == AX.cuePromptOK })
        XCTAssertTrue(sheet.defaultButtonCell === ok.cell, "Return is the prompt button's key", file: file, line: line)
        XCTAssertTrue(ok.isEnabled, file: file, line: line)
        if sheet.isKeyWindow {
            XCTAssertTrue(
                sheet.performKeyEquivalent(with: try returnEvent(in: sheet)), "Return presses the button", file: file,
                line: line)
        } else {
            ok.performClick(nil)
        }
    }

    private func returnEvent(in window: NSWindow) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36))
    }

    func testTheSelectCueWindowsPlayheadButtonSelectsThePlayheadsCue() async throws {
        try await threeCues()
        // With the lock off the selection can differ from the playhead: the playhead on cue 2, cue 1 selected.
        guard case .success = await store.send(command: .setSwitch(.lockPlayhead, false)) else {
            return XCTFail("setting")
        }
        await assertEventually("the lock is off") { self.store.isOn(.lockPlayhead) == false }
        wc.cueList.setPlayhead(cues[1])
        await playheadSettled(on: cues[1])
        click(cues[0])
        await sync()
        XCTAssertEqual(store.playheads[list], cues[1])
        XCTAssertEqual(wc.cueList.selectedIDs(), [cues[0]])
        let sheet = try await cueSheet(movePlayhead: false)
        let view = try XCTUnwrap(sheet.contentView)
        let playhead = try XCTUnwrap(buttons(in: view).first { $0.accessibilityIdentifier() == AX.cuePromptPlayhead })
        XCTAssertTrue(playhead.isEnabled)
        XCTAssertEqual(playhead.keyEquivalent, "p")
        XCTAssertEqual(playhead.keyEquivalentModifierMask, [.command])
        playhead.performClick(nil)
        await assertEventually("the playhead's cue is selected") { self.wc.cueList.selectedIDs() == [self.cues[1]] }
        XCTAssertNil(wc.window?.attachedSheet)
    }

    /// Flow: View > Move Playhead to Cue: one Move to Cue button and no Cancel or playhead button; Esc closes the
    /// sheet and moves nothing.
    func testTheMovePlayheadToCueSheetHasOneButtonAndEscClosesIt() async throws {
        try await threeCues()
        click(cues[1])
        try await assertAllOn(cues[1])
        let sheet = try await cueSheet(movePlayhead: true)
        let view = try XCTUnwrap(sheet.contentView)
        XCTAssertEqual(
            buttons(in: view).map(\.title).filter { !$0.isEmpty }, [loc("menu.view.movePlayheadToCue.ok")])
        let field = try XCTUnwrap(sheetField(AX.cuePromptField, in: view))
        field.stringValue = try XCTUnwrap(store.model?.cue(cues[2])?.number)
        let esc = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: sheet.windowNumber,
                context: nil, characters: "\u{1B}", charactersIgnoringModifiers: "\u{1B}", isARepeat: false,
                keyCode: 53))
        sheet.sendEvent(esc)
        await assertEventually("the sheet is gone") { self.wc.window?.attachedSheet == nil }
        await sync()
        XCTAssertEqual(store.playheads[list], cues[1], "Esc moved nothing")
    }

    /// A number no cue has, or none typed, in Edit Mode: a footer notice and no alert, so Space still GOes.
    func testAWrongOrEmptyNumberInThePromptIsAFooterNoticeAndGoStillStartsTheCue() async throws {
        try await threeCues()
        click(cues[0])
        try await assertAllOn(cues[0])
        for (typed, notice) in [
            ("no-such", String(format: loc("cue.prompt.notFound"), "no-such")), ("", loc("cue.prompt.empty")),
        ] {
            let sheet = try await cueSheet(movePlayhead: typed.isEmpty)
            let view = try XCTUnwrap(sheet.contentView)
            try XCTUnwrap(sheetField(AX.cuePromptField, in: view)).stringValue = typed
            try pressReturn(in: sheet)
            await assertEventually("the sheet is gone") { self.wc.window?.attachedSheet == nil }
            XCTAssertEqual(wc.footer.noticeLabel.stringValue, notice)
            XCTAssertNil(wc.window?.attachedSheet, "no alert sheet is up")
            let before = goes()
            try await space()
            XCTAssertEqual(goes(), before + 1, "Space is GO with the prompt answered wrongly")
        }
    }

    /// The corner close control closes the prompt, answers nothing and moves nothing.
    func testTheCuePromptsCloseControlClosesItAndMovesNothing() async throws {
        try await threeCues()
        let sheet = try await cueSheet(movePlayhead: true)
        let view = try XCTUnwrap(sheet.contentView)
        let close = try XCTUnwrap(buttons(in: view).first { $0.accessibilityIdentifier() == AX.cuePromptClose })
        try XCTUnwrap(sheetField(AX.cuePromptField, in: view)).stringValue = try XCTUnwrap(
            store.model?.cue(cues[2])?.number)
        close.performClick(nil)
        await assertEventually("the sheet is gone") { self.wc.window?.attachedSheet == nil }
        await sync()
        XCTAssertEqual(store.playheads[list], cues[0])
    }

    // MARK: Menus

    func testTheSidebarTabMenuItemSwitchesBetweenListsAndActiveCues() async throws {
        try await threeCues()
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.toggleSidebarTab(_:)))
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertFalse(wc.isVisible(.sidebar))
        delegate.toggleSidebarTab(nil)
        XCTAssertTrue(wc.isVisible(.sidebar))
        XCTAssertEqual(wc.sidebar.tabs.selectedSegment, 1)
        delegate.toggleSidebarTab(nil)
        XCTAssertEqual(wc.sidebar.tabs.selectedSegment, 0)
    }

    func testThePlayheadMovesToTheTopOfTheNextAndPreviousSequence() async throws {
        try await threeCues()
        await wc.editor.setContinue(of: cues[0], to: "auto_continue")
        await assertEventually {
            self.store.model?.cue(self.cues[0])?.raw["continue_mode"]?.stringValue == "auto_continue"
        }
        click(cues[0])
        try await assertAllOn(cues[0])
        let delegate = listDelegate
        let next = try menuItem(#selector(AppDelegate.movePlayheadNextSequence(_:)))
        let previous = try menuItem(#selector(AppDelegate.movePlayheadPreviousSequence(_:)))
        XCTAssertEqual(next.keyEquivalent, "=", "the items show their keys (QLab)")
        XCTAssertEqual(previous.keyEquivalent, "-")
        XCTAssertTrue(delegate.validateMenuItem(next))
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.cueList.outlineView))
        XCTAssertNil(app.handleKeyDown(try key("=", code: 24)), "= is the next-sequence key")
        await assertEventually("cues 1 and 2 are one sequence: the next top is cue 3") {
            self.store.playheads[self.list] == self.cues[2]
        }
        XCTAssertNil(app.handleKeyDown(try key("-", code: 27)), "- is the previous-sequence key")
        await assertEventually("back at the top of the first") { self.store.playheads[self.list] == self.cues[0] }
        delegate.movePlayheadPreviousSequence(nil)
        await sync()
        XCTAssertEqual(store.playheads[list], cues[0], "there is no sequence before the first")
        // Typing keeps the key.
        wc.cueList.beginCellEdit(cues[0], column: "name")
        XCTAssertNotNil(app.handleKeyDown(try key("=", code: 24)))
        XCTAssertEqual(store.playheads[list], cues[0])
        XCTAssertFalse(delegate.validateMenuItem(next), "the item is off while text is typed, so = types")
    }

    func testShowWorkspaceInFinderRevealsTheSavedFileAndIsOffForAnUnsavedOne() async throws {
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.showWorkspaceInFinder(_:)))
        XCTAssertFalse(delegate.validateMenuItem(item), "an unsaved workspace has no file")
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).openlab")
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        app.pickSaveURL = { _, _ in SaveTarget(url: url) }
        let saved = await app.saveWorkspace(store, asNew: true)
        XCTAssertTrue(saved)
        await assertEventually("the engine knows the path") { self.store.document?.path != nil }
        XCTAssertTrue(delegate.validateMenuItem(item))
        var shown: [URL] = []
        app.revealInFinder = { shown = $0 }
        delegate.showWorkspaceInFinder(nil)
        await assertEventually("the file is looked for off the main thread, then shown") { !shown.isEmpty }
        XCTAssertEqual(
            shown.map { $0.standardizedFileURL.resolvingSymlinksInPath() },
            [url.standardizedFileURL.resolvingSymlinksInPath()])
    }

    /// Menu validation runs on most key presses; a stat there on a stalled share would hold up GO
    /// and Esc. It must not touch the file at all.
    func testShowInFinderValidationDoesNoFileAccessAndTheActionNeverBlocksOnAStalledVolume() async throws {
        let item = try menuItem(#selector(AppDelegate.showWorkspaceInFinder(_:)))
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).openlab")
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        app.pickSaveURL = { _, _ in SaveTarget(url: url) }
        let saved = await app.saveWorkspace(store, asNew: true)
        XCTAssertTrue(saved)
        await assertEventually("the engine knows the path") { self.store.document?.path != nil }
        let looks = LockedCounter()
        app.fileReach.exists = { _ in
            looks.bump()
            return true
        }
        var held: (@MainActor () -> Void)?
        let waits = ManualScheduler()
        app.fileReach.scheduler = waits
        var runs = 0
        app.fileReach.run = { work, deliver in
            runs += 1
            held = { deliver(work()) }
        }
        // The file is gone: a validation that looked at it would turn the item off.
        try FileManager.default.removeItem(at: url)
        XCTAssertTrue(listDelegate.validateMenuItem(item), "on for a saved show, whatever the volume does")
        XCTAssertEqual(looks.value, 0, "validation looked at no file")
        // The action returns at once with the look still pending, and says so when the wait runs out.
        var shown = 0
        app.revealInFinder = { _ in shown += 1 }
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        listDelegate.showWorkspaceInFinder(nil)
        XCTAssertEqual(looks.value, 0)
        for _ in 0..<1000 where await waits.waitingCount == 0 { await Task.yield() }
        await waits.fire()
        let name = URL(fileURLWithPath: try XCTUnwrap(store.document?.path)).lastPathComponent
        await assertEventually("the notice") {
            alerts.log == ["info:" + String(format: loc("showInFinder.unreachable"), name)]
        }
        // Another click while that stat is still out parks no second thread, and says so at once.
        listDelegate.showWorkspaceInFinder(nil)
        XCTAssertEqual(runs, 1)
        XCTAssertEqual(alerts.log.count, 2)
        // The volume answers late: nothing is shown after the notices.
        try XCTUnwrap(held)()
        XCTAssertEqual(shown, 0)
        XCTAssertEqual(alerts.log.count, 2)
        // Once it has answered, a click looks again.
        listDelegate.showWorkspaceInFinder(nil)
        XCTAssertEqual(runs, 2)
        // The seam holds the callback, which holds the app: let go of it so no window outlives the test.
        held = nil
        app.fileReach.run = { _, _ in }
    }

    func testShowInFinderSaysSoWhenTheSavedFileIsGone() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).openlab")
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        app.pickSaveURL = { _, _ in SaveTarget(url: url) }
        let saved = await app.saveWorkspace(store, asNew: true)
        XCTAssertTrue(saved)
        await assertEventually("the engine knows the path") { self.store.document?.path != nil }
        try FileManager.default.removeItem(at: url)
        var shown = 0
        app.revealInFinder = { _ in shown += 1 }
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        listDelegate.showWorkspaceInFinder(nil)
        await assertEventually("the notice") {
            alerts.log == ["info:" + String(format: loc("showInFinder.missing"), url.lastPathComponent)]
        }
        XCTAssertEqual(shown, 0)
    }

    func testPasteLevelsCopiesTheLevelsOfTheCopiedCueOntoTheSelectionAndIsOffWithNothingCopied() async throws {
        try await threeCues()
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        addTeardownBlock { @MainActor in pasteboard.releaseGlobally() }
        wc.editor.pasteboard = pasteboard
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.pasteLevels(_:)))
        wc.cueList.select([cues[1]])
        XCTAssertFalse(delegate.validateMenuItem(item), "nothing is copied")
        var levels = try XCTUnwrap(store.model?.cue(cues[0])?.raw["kind"]?["levels"])
        levels.set("master_db", .double(-7))
        _ = await store.send(command: .setProperty(cues[0], .kindFields(["levels": levels])))
        wc.cueList.select([cues[0]])
        delegate.copyCues(nil)
        await assertEventually { self.wc.editor.clipboardCue != nil }
        wc.cueList.select([cues[1]])
        XCTAssertTrue(delegate.validateMenuItem(item))
        delegate.pasteLevels(nil)
        await assertEventually("the level went over") {
            self.store.model?.cue(self.cues[1])?.raw["kind"]?["levels"]?["master_db"]?.doubleValue == -7
        }
        XCTAssertNotEqual(store.model?.cue(cues[2])?.raw["kind"]?["levels"]?["master_db"]?.doubleValue, -7)
    }

    /// Flow "Paste an integrated fade shape": the copied Audio cue's fade in goes onto the selected
    /// Audio cues from Tools, with no sheet; the item is off with nothing copied.
    // MARK: Fade tools (Tools menu)

    /// An Audio cue of a long two-channel tone, a Video cue and a Fade cue aimed at the Audio cue, made as
    /// an operator makes them.
    private func fadeToolsWorkspace() async throws -> (audio: ModelID, video: ModelID, fade: ModelID) {
        wc.cueList.isLeftButtonDown = { false }
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        let tone = dir.appendingPathComponent("tone.wav")
        try writeWAV(tone, seconds: 20)
        let added = await wc.editor.addFiles([tone], parent: nil, index: 0)
        let audio = try XCTUnwrap(added.first)
        let madeVideo = await wc.editor.add(.video, after: [audio])
        let video = try XCTUnwrap(madeVideo)
        let madeFade = await wc.editor.add(.fade, after: [video])
        let fade = try XCTUnwrap(madeFade)
        guard case .success = await store.send(command: .setProperty(fade, .target(audio))) else {
            throw TestEngineError.refused("the Fade could not be aimed")
        }
        await sync()
        await assertEventually("the workspace is shown") {
            self.wc.cueList.node(fade) != nil && self.kind(fade)?["target"]?.stringValue == audio.raw
        }
        return (audio, video, fade)
    }

    /// Gives `fade` a short run that leaves its target playing, moving the main level and the cue outputs
    /// listed (nil: not moved).
    private func setFade(_ fade: ModelID, master: Double?, outputs: [Double?]) async {
        let levels = JSONValue.object([
            "master_db": master.map { .double($0) } ?? .null,
            "output_db": .array(outputs.map { $0.map { .double($0) } ?? .null }),
            "crosspoints": .array([]),
        ])
        let edits: [CueProperty] = [
            .duration(0.2), .kindFields(["stop_target_when_done": .bool(false), "levels": levels]),
        ]
        for edit in edits {
            guard case .success = await store.send(command: .setProperty(fade, edit)) else {
                return XCTFail("fade settings")
            }
        }
        await sync()
    }

    /// The loudest each device output gets over three tenths of a second of the show, after a tenth for
    /// an action to reach the sound.
    private func heardOnDevice() async throws -> [Float] {
        try await play(0.1)
        wire.resetDevicePeaks()
        for _ in 0..<3 { try await play(0.1) }
        return wire.devicePeaks.values.first ?? []
    }

    /// The Revert fade actions the app sent for `fade`.
    private func revertsSent(_ fade: ModelID) -> Int {
        wire.sent.filter { if case .transport(_, .revertFade(let c)) = $0 { return c == fade } else { return false } }
            .count
    }

    /// Chooses Tools > Revert fade action and waits until the engine has done it.
    private func chooseRevert(_ delegate: AppDelegate, _ fade: ModelID) async {
        let before = revertsSent(fade)
        delegate.revertFade(nil)
        await assertEventually("sent") { self.revertsSent(fade) == before + 1 }
        await sync()
    }

    private func dB(_ db: Double) -> Double { pow(10, db / 20) }

    /// Flow "Set audio levels from target, from the Tools menu".
    func testSetAudioLevelsFromTargetFromTheToolsMenu() async throws {
        let (audio, video, fade) = try await fadeToolsWorkspace()
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.takeLevelsFromTarget(_:)))
        XCTAssertEqual(item.keyEquivalent, "t")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command, .shift])
        var levels = try XCTUnwrap(kind(audio)?["levels"])
        levels.set("master_db", .double(-7))
        guard case .success = await store.send(command: .setProperty(audio, .kindFields(["levels": levels]))) else {
            return XCTFail("the target's levels")
        }
        await assertEventually { self.kind(audio)?["levels"]?["master_db"]?.doubleValue == -7 }
        let old = kind(fade)?["levels"]
        XCTAssertNotEqual(old?["master_db"]?.doubleValue, -7, "the Fade's levels differ from the target's")
        wc.cueList.select([fade])
        await assertEventually("the Fade is shown") { self.wc.inspector.cue?.id == fade }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        await assertEventually("on for a Fade of an Audio cue") { delegate.validateMenuItem(item) }
        guard delegate.validateMenuItem(item) else {
            return XCTFail(
                "inspector \(wc.inspector.canSetFadeLevelsFromTarget), panel \(wc.inspector.fadeLevels.canSetFromTarget), "
                    + "responder \(String(describing: wc.window?.firstResponder)), front \(String(describing: app.frontController === wc))"
            )
        }
        delegate.takeLevelsFromTarget(nil)
        await assertEventually("the Fade has the target's levels") {
            self.kind(fade)?["levels"]?["master_db"]?.doubleValue == -7
        }
        XCTAssertNil(wc.window?.attachedSheet, "no paste sheet")
        await assertEventually("its Levels tab shows them") { self.wc.inspector.fadeLevels.levels?.db(.master) == -7 }
        delegate.undoEdit(nil)
        await assertEventually("Undo restores the old ones") { self.kind(fade)?["levels"] == old }
        await assertEventually { self.wc.inspector.fadeLevels.levels?.db(.master) != -7 }

        guard case .success = await store.send(command: .setProperty(fade, .target(video))) else {
            return XCTFail("aim at the Video cue")
        }
        await assertEventually("greyed for a target that is not an Audio cue") { !delegate.validateMenuItem(item) }
        wc.cueList.select([audio])
        XCTAssertFalse(delegate.validateMenuItem(item), "greyed when the selection is not a Fade")
    }

    /// Flow "Set video geometry from target, from the Tools menu".
    func testSetVideoGeometryFromTargetFromTheToolsMenu() async throws {
        let (_, video, fade) = try await fadeToolsWorkspace()
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.takeGeometryFromTarget(_:)))
        XCTAssertEqual(item.keyEquivalent, "v")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command, .option, .control])
        let placed: [String: JSONValue] = [
            "opacity": .double(0.5), "translation": .object(["x": .double(120), "y": .double(-40)]),
        ]
        guard case .success = await store.send(command: .setProperty(video, .kindFields(placed))) else {
            return XCTFail("the Video cue's geometry")
        }
        wc.cueList.select([fade])
        await assertEventually { self.wc.inspector.cue?.id == fade }
        XCTAssertFalse(delegate.validateMenuItem(item), "greyed for a target that is not a Video cue")
        guard case .success = await store.send(command: .setProperty(fade, .target(video))) else {
            return XCTFail("aim at the Video cue")
        }
        await assertEventually("on for a Fade of a Video cue") { delegate.validateMenuItem(item) }
        delegate.takeGeometryFromTarget(nil)
        await assertEventually("the Fade has the target's geometry") {
            self.kind(fade)?["geometry"]?["opacity"]?.doubleValue == 0.5
        }
        XCTAssertEqual(kind(fade)?["geometry"]?["translation"]?["x"]?.doubleValue, 120)
        XCTAssertEqual(kind(fade)?["geometry"]?["translation"]?["y"]?.doubleValue, -40)
        XCTAssertNil(wc.window?.attachedSheet, "no sheet")
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "fadeGeometry")
        let panel = wc.inspector.fadeGeometry
        await assertEventually("the fields show them") {
            panel.opacityField.stringValue == "50" && panel.xField.stringValue == "120"
                && panel.yField.stringValue == "-40"
        }
    }

    /// Flow "Paste integrated fade shape skips the sheet": a copied Audio cue's fade-in, with a custom shape,
    /// goes onto an Audio cue, a Video cue and a Fade cue in turn, levels untouched, each undone by Undo.
    func testPasteIntegratedFadeShapeSkipsTheSheet() async throws {
        try await threeCues()
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        addTeardownBlock { @MainActor in pasteboard.releaseGlobally() }
        wc.editor.pasteboard = pasteboard
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.pasteFadeShape(_:)))
        wc.cueList.select([cues[1]])
        XCTAssertFalse(delegate.validateMenuItem(item), "nothing is copied")
        let madeVideo = await wc.editor.add(.video, after: [cues[2]])
        let video = try XCTUnwrap(madeVideo)
        let madeFade = await wc.editor.add(.fade, after: [video])
        let fade = try XCTUnwrap(madeFade)
        let madeMemo = await wc.editor.add(.memo, after: [fade])
        let memo = try XCTUnwrap(madeMemo)
        await assertEventually { self.wc.cueList.node(memo) != nil }
        var fadeIn = try XCTUnwrap(kind(cues[0])?["fade_in"])
        fadeIn.set("duration", .double(2.5))
        let custom = JSONValue.object([
            "type": .string("custom"), "parameter": .double(1),
            "points": .array([.object(["t": .double(0.5), "v": .double(0.8)])]),
        ])
        let shape = JSONValue.object(["rising": custom, "falling": custom, "lock": .bool(false)])
        guard
            case .success = await store.send(
                command: .setProperty(cues[0], .kindFields(["fade_in": fadeIn, "fade_shape": shape])))
        else { return XCTFail("the custom fade-in") }
        await assertEventually { self.kind(self.cues[0])?["fade_shape"]?["rising"]?["type"] == .string("custom") }
        wc.cueList.select([cues[0]])
        delegate.copyCues(nil)
        await assertEventually { self.wc.editor.clipboardCue != nil }
        for target in [cues[1], video, fade] {
            let before = kind(target)
            wc.cueList.select([target])
            XCTAssertTrue(delegate.validateMenuItem(item), "on for \(target)")
            delegate.pasteFadeShape(nil)
            await assertEventually("the fade went over") {
                target == fade
                    ? self.kind(fade)?["curve"]?["rising"]?["type"] == .string("custom")
                    : self.kind(target)?["fade_in"]?["duration"]?.doubleValue == 2.5
            }
            if target == cues[1] {
                XCTAssertEqual(kind(target)?["fade_shape"]?["rising"]?["type"], .string("custom"), "with its shape")
            }
            XCTAssertNil(wc.window?.attachedSheet, "no Paste Cue Properties sheet")
            XCTAssertEqual(kind(target)?["levels"], before?["levels"], "the cue's levels untouched")
            delegate.undoEdit(nil)
            await assertEventually("Undo reverts it") { self.kind(target) == before }
        }
        XCTAssertNotEqual(kind(cues[2])?["fade_in"]?["duration"]?.doubleValue, 2.5, "only the selection")
        wc.cueList.select([memo])
        XCTAssertFalse(delegate.validateMenuItem(item), "greyed for a cue with no built-in fade")
    }

    /// Flow "Revert fade action restores only what the Fade changed": the Fade took the main level to
    /// -20 dB and output 1 to -10 dB; the operator then set output 2 by hand to -6 dB. Reverting puts the
    /// main level and output 1 back and leaves output 2 at -6 dB, with nothing on the undo stack.
    func testRevertFadeActionRestoresOnlyWhatTheFadeChanged() async throws {
        let (audio, _, fade) = try await fadeToolsWorkspace()
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.revertFade(_:)))
        XCTAssertEqual(item.keyEquivalent, "r")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command, .shift])
        await setFade(fade, master: -20, outputs: [-10])
        guard case .success = await store.transport(.start(cue: audio)) else { return XCTFail("start") }
        let before = try await heardOnDevice()
        XCTAssertEqual(before.count, 2, "both outputs are heard")
        XCTAssertGreaterThan(before.min() ?? 0, 0.01)
        guard case .success = await store.transport(.start(cue: fade)) else { return XCTFail("run the Fade") }
        try await play(0.5)
        var levels = try XCTUnwrap(kind(audio)?["levels"])
        var outputs = try XCTUnwrap(levels["outputs"]?.arrayValue)
        outputs[1].set("db", .double(-6))
        levels.set("outputs", .array(outputs))
        guard case .success = await store.send(command: .setProperty(audio, .kindFields(["levels": levels]))) else {
            return XCTFail("output 2 by hand")
        }
        let faded = try await heardOnDevice()
        XCTAssertEqual(Double(faded[0] / before[0]), dB(-30), accuracy: dB(-30) * 0.1, "main and output 1 faded")
        XCTAssertEqual(Double(faded[1] / before[1]), dB(-26), accuracy: dB(-26) * 0.1, "main faded, output 2 by hand")
        let step = store.document?.undoName

        wc.cueList.select([fade])
        XCTAssertTrue(delegate.validateMenuItem(item))
        await chooseRevert(delegate, fade)
        let reverted = try await heardOnDevice()
        XCTAssertEqual(Double(reverted[0] / before[0]), 1, accuracy: 0.05, "main and output 1 back")
        XCTAssertEqual(Double(reverted[1] / before[1]), dB(-6), accuracy: dB(-6) * 0.05, "output 2 still at -6 dB")
        XCTAssertEqual(store.document?.undoName, step, "nothing on the undo stack")
        XCTAssertEqual(kind(audio)?["levels"]?["outputs"]?.arrayValue?[1]["db"]?.doubleValue, -6, "the edit is kept")
        XCTAssertEqual(store.cueStates[audio]?.state, .running, "the target plays on")
    }

    /// Flow "Revert before the Fade has run does nothing": no level change, no sheet, nothing to undo; the
    /// item is off for a cue that is not a Fade.
    func testRevertBeforeTheFadeHasRunDoesNothing() async throws {
        let (audio, _, fade) = try await fadeToolsWorkspace()
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.revertFade(_:)))
        await setFade(fade, master: -20, outputs: [-10])
        wc.cueList.select([audio])
        XCTAssertFalse(delegate.validateMenuItem(item), "greyed for a cue that is not a Fade")
        guard case .success = await store.transport(.start(cue: audio)) else { return XCTFail("start") }
        let before = try await heardOnDevice()
        let step = store.document?.undoName
        wc.cueList.select([fade])
        XCTAssertTrue(delegate.validateMenuItem(item))
        await chooseRevert(delegate, fade)
        let after = try await heardOnDevice()
        for (a, b) in zip(after, before) { XCTAssertEqual(Double(a / b), 1, accuracy: 0.05, "no level change") }
        XCTAssertNil(wc.window?.attachedSheet, "no sheet")
        XCTAssertEqual(store.document?.undoName, step, "nothing on the undo stack")
        XCTAssertFalse(store.logEntries.contains { $0.level == .error }, "no error")
    }

    /// Flow "Revert applies on a Fade of a playing cue and a stopped one": reverted while its target plays,
    /// the level comes back at once; reverted after its target stopped, the target's stored levels stay
    /// and its next play uses them.
    func testRevertAppliesOnAFadeOfAPlayingCueAndAStoppedOne() async throws {
        let (audio, _, fade) = try await fadeToolsWorkspace()
        let delegate = listDelegate
        await setFade(fade, master: -20, outputs: [])
        guard case .success = await store.transport(.start(cue: audio)) else { return XCTFail("start") }
        let before = try await heardOnDevice()
        guard case .success = await store.transport(.start(cue: fade)) else { return XCTFail("run the Fade") }
        try await play(0.5)
        let faded = try await heardOnDevice()
        XCTAssertEqual(Double(faded[0] / before[0]), dB(-20), accuracy: dB(-20) * 0.1)
        wc.cueList.select([fade])
        await chooseRevert(delegate, fade)
        let playing = try await heardOnDevice()
        XCTAssertEqual(Double(playing[0] / before[0]), 1, accuracy: 0.05, "back on the playing cue")

        guard case .success = await store.transport(.start(cue: fade)) else { return XCTFail("run it again") }
        try await play(0.5)
        guard case .success = await store.transport(.stop(cue: audio, fadeOut: nil)) else { return XCTFail("stop") }
        try await play(0.2)
        await assertEventually("stopped") { self.store.cueStates[audio]?.state != .running }
        await chooseRevert(delegate, fade)
        XCTAssertEqual(kind(audio)?["levels"]?["master_db"]?.doubleValue, 0, "the target's stored levels")
        guard case .success = await store.transport(.start(cue: audio)) else { return XCTFail("play it again") }
        let again = try await heardOnDevice()
        XCTAssertEqual(Double(again[0] / before[0]), 1, accuracy: 0.05, "its next play uses them")
    }

    /// Flow "Gangs on a Fade survive reopen and fade together": outputs 1 and 2 ganged on the Fade's
    /// Levels tab, saved and reopened, show their gang; running the Fade takes both down as one.
    func testGangsOnAFadeSurviveReopenAndFadeTogether() async throws {
        let (audio, _, fade) = try await fadeToolsWorkspace()
        await setFade(fade, master: nil, outputs: [])
        guard case .success = await store.send(command: .setProperty(fade, .duration(1))) else {
            return XCTFail("a second long")
        }
        wc.cueList.select([fade])
        await assertEventually { self.wc.inspector.cue?.id == fade }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        wc.inspector.view.layoutSubtreeIfNeeded()
        var p = wc.inspector.fadeLevels
        for o in 0..<2 { p.assignGang("a", to: .output(o)) }
        await assertEventually("ganged") {
            self.kind(fade)?["levels"]?["gangs"]?.arrayValue?.map { $0.arrayValue?.compactMap(\.doubleValue) } == [
                [0, 1]
            ]
        }
        // Output 1's fader dragged to -12 dB: output 2, which the Fade did not move, joins in there.
        p.select(.output(0))
        p.beginGesture()
        p.fader.doubleValue = -12
        _ = p.fader.target?.perform(p.fader.action, with: p.fader)
        p.endGesture()
        await assertEventually("the other output joins in at the level") {
            self.kind(fade)?["levels"]?["output_db"]?.arrayValue?.map(\.doubleValue) == [-12, -12]
        }

        let path = engine.folder.appendingPathComponent("fade-gangs-\(UUID().uuidString).openlab").path
        guard case .success = await store.saveAs(path: path) else { return XCTFail("save") }
        _ = await app.session.close(doc: doc, discardChanges: true)
        guard case .success(let opened) = await app.session.open(path: path) else { return XCTFail("open") }
        doc = opened
        await assertEventually("the window shows the workspace") {
            self.app.windows[self.doc]?.store.model != nil && self.app.windows[self.doc]?.cueList.listID != nil
        }
        await assertEventually { self.wc.cueList.node(fade) != nil }
        wc.cueList.isLeftButtonDown = { false }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1400, height: 900), display: false)
        click(fade)
        await assertEventually("the reopened Fade is shown") { self.wc.inspector.cue?.id == fade }
        guard wc.inspector.tabView.indexOfTabViewItem(withIdentifier: "fadeLevels") != NSNotFound else {
            return XCTFail("no Levels tab on the reopened Fade")
        }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        p = wc.inspector.fadeLevels
        await assertEventually("the gang is shown as before") {
            p.matrix.columnLabel(0).hasSuffix(" A") && p.matrix.columnLabel(1).hasSuffix(" A")
        }

        guard case .success = await store.transport(.start(cue: audio)) else { return XCTFail("start") }
        let before = try await heardOnDevice()
        guard case .success = await store.transport(.start(cue: fade)) else { return XCTFail("run the Fade") }
        try await play(0.3)
        wire.resetDevicePeaks()
        try await play(0.1)
        let midway = wire.devicePeaks.values.first ?? []
        XCTAssertEqual(midway.count, 2)
        XCTAssertLessThan(Double(midway[0] / before[0]), 0.95, "on its way down")
        XCTAssertEqual(
            Double(midway[0] / before[0]), Double(midway[1] / before[1]), accuracy: 0.02, "the two move as one")
        try await play(1)
        let done = try await heardOnDevice()
        for o in 0..<2 { XCTAssertEqual(Double(done[o] / before[o]), dB(-12), accuracy: dB(-12) * 0.05) }
    }

    func testEnterFullScreenIsAMenuItemOnTheWorkspaceWindowAndTheItemNamesWhatItDoes() async throws {
        try await threeCues()
        let delegate = listDelegate
        let item = try menuItem(#selector(AppDelegate.toggleWorkspaceFullScreen(_:)))
        XCTAssertEqual(item.keyEquivalent, "f")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command, .shift])
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.title, loc("menu.view.enterFullScreen"))
        XCTAssertTrue(
            try XCTUnwrap(wc.window).collectionBehavior.contains(.fullScreenPrimary), "the window can go full screen")
    }

    // MARK: Names

    func testAnUnnamedCueWithNoDefaultNameShowsAnEmptyNameCellAndDefaultNamesAreLowerCase() async throws {
        try await threeCues()
        let addedMemo = await wc.editor.add(.memo, after: [])
        let memo = try XCTUnwrap(addedMemo)
        await assertEventually { self.wc.cueList.node(memo) != nil }
        XCTAssertEqual(cellText(memo, "name"), "", "no kind label stands in for a name")
        let addedFade = await wc.editor.add(.fade, after: [cues[0]])
        let fade = try XCTUnwrap(addedFade)
        await assertEventually("fade named after its target, was \(String(describing: self.cellText(fade, "name")))") {
            self.cellText(fade, "name") == "fade 1.wav"
        }
        let addedWait = await wc.editor.add(.wait, after: [])
        let wait = try XCTUnwrap(addedWait)
        await assertEventually { self.cellText(wait, "name") == "wait 00:05.00" }
    }
}

/// What a screen reader hears (UI-05): each test is a state, what happens, and what is said. The same words
/// as the Windows app's.
@MainActor
final class ScreenReaderTests: XCTestCase {
    typealias H = CueListHarness
    private var told: [String] = []
    private var putBack: () -> Void = {}

    override func setUp() async throws {
        let (listening, announce) = (SpokenNotices.isListening, SpokenNotices.announce)
        putBack = { (SpokenNotices.isListening, SpokenNotices.announce) = (listening, announce) }
    }

    private func listen(_ on: Bool = true) {
        SpokenNotices.isListening = { on }
        SpokenNotices.announce = { [weak self] text, _ in self?.told.append(text) }
    }

    override func tearDown() async throws { putBack() }

    private func row(_ h: H, _ id: ModelID) throws -> NSTableRowView {
        let row = h.spy.row(forItem: try XCTUnwrap(h.vc.node(id)))
        return try XCTUnwrap(h.spy.rowView(atRow: row, makeIfNecessary: true))
    }

    private func said(_ h: H, _ id: ModelID) throws -> String { try row(h, id).accessibilityLabel() ?? "" }

    private func problems(_ cue: ModelID, _ types: String...) -> String {
        let list = types.map { #"{"type":"\#($0)"}"# }.joined(separator: ",")
        return #"{"type":"problems","cue":"\#(cue)","problems":[\#(list)]}"#
    }

    /// The demo show mid-show: a row says its cue, state, type, target and the times that are not zero, a
    /// closed group that a cue inside is flagged, and the cues of an open one how deep they are.
    func testARowSaysItsCueItsStateTypeTargetAndTimes() async throws {
        let h = try await H()
        XCTAssertEqual(try said(h, H.intro), "1 \u{00B7} Intro, playing; Audio, file a.wav, duration 2 minutes")
        let fade = try said(h, H.fade)
        XCTAssertTrue(fade.contains(", broken, standing by; "), fade)
        XCTAssertTrue(fade.contains("Fade, target 1 \u{00B7} Intro, duration 5 seconds"), fade)
        XCTAssertFalse(fade.contains("wait"), "a zero is not said: \(fade)")
        let group = try said(h, H.group)
        XCTAssertTrue(group.hasPrefix("2 \u{00B7} Act One, a cue inside is flagged; "), group)
        XCTAssertTrue(group.hasSuffix("Group"), group)

        h.spy.expandItem(try XCTUnwrap(h.vc.node(H.group)))
        XCTAssertFalse(try said(h, H.group).contains("flagged"))
        XCTAssertTrue(h.spy.isItemExpanded(h.vc.node(H.group)), "AppKit says it is open")
        XCTAssertEqual(
            try said(h, H.rain),
            "2.2 \u{00B7} Rain, paused, flagged; Audio, file r.wav, duration 1 minute 35.5 seconds, "
                + "level 2")
        let radio = try said(h, H.radio)
        let why = SpokenCue.oneLine(loc("broken.device_lost"))
        XCTAssertEqual(radio, "2.3 \u{00B7} Radio, broken; \(why), Audio, file o.wav, level 2")
        var intro = try XCTUnwrap(h.store.model?.cue(H.intro)?.raw)
        intro.set("continue_mode", .string("auto_follow"))
        try h.change(upserts: [try H.upsertJSON(intro, index: 0)])
        XCTAssertTrue(try said(h, H.intro).hasSuffix("duration 2 minutes, Auto-follow"))
    }

    /// GO moves the playhead and a cue ends: the rows say so when they are next read; a disarmed cue says it.
    func testARowSaysWhatIsSoWhenItIsRead() async throws {
        let h = try await H()
        try h.runtime(
            #"{"type":"playhead","list":"\#(H.list)","cue":"\#(H.intro)"},{"type":"cue_state","cue":"\#(H.intro)","state":"idle"}"#
        )
        let standing = try said(h, H.intro)
        XCTAssertTrue(standing.hasPrefix("1 \u{00B7} Intro, standing by; "), standing)
        XCTAssertFalse(try said(h, H.fade).contains("standing by"))
        var intro = try XCTUnwrap(h.vc.node(H.intro)).cue.raw
        intro.set("armed", .bool(false))
        try h.change(upserts: [try H.upsertJSON(intro, index: 0)])
        let disarmed = try said(h, H.intro)
        XCTAssertTrue(disarmed.hasPrefix("1 \u{00B7} Intro, standing by, disarmed; "), disarmed)
    }

    func testATimeIsSaidInWordsWithoutItsZeros() {
        let times: [(Double, String)] = [
            (0, "0 seconds"), (1, "1 second"), (2.5, "2.5 seconds"), (0.05, "0.05 seconds"), (60, "1 minute"),
            (3723.25, "1 hour 2 minutes 3.25 seconds"), (59.999, "1 minute"),
        ]
        for (seconds, words) in times { XCTAssertEqual(SpokenCue.time(seconds), words) }
    }

    /// GO names the cue it fires, and says when it cannot be pressed.
    func testGoSaysTheCueItFires() async throws {
        let store = try Rig.offline(H.demoSnapshot()).store
        let wc = WorkspaceWindowController(store: store)
        defer { wc.window?.close() }
        let go = wc.masthead.goButton
        func name(_ cue: String) -> String {
            String(format: loc("masthead.go.fires"), loc("masthead.go.label"), cue)
        }
        XCTAssertEqual(go.accessibilityLabel(), name(wc.masthead.standbyField.stringValue))
        let move = #"{"type":"playhead","list":"\#(H.list)","cue":"\#(H.intro)"}"#
        let message = #"{"type":"runtime","seq":\#(store.runtimeSeq + 1),"changes":[\#(move)]}"#
        XCTAssertEqual(store.receive(try ServerMessage.decode(message)), .applied)
        await assertEventually { go.accessibilityLabel() == name("1 \u{00B7} Intro") }
        wc.masthead.isGoLocked = true
        XCTAssertFalse(go.isEnabled)
    }

    /// With a sheet on the window a screen reader's press on GO, a tile, the cue toolbar, New List, New Cart or
    /// the mode switch does nothing, as the mouse's
    /// does; once it is answered GO is GO again.
    func testAPressUnderASheetDoesNothing() async throws {
        let wc = WorkspaceWindowController(store: try Rig.offline(H.demoSnapshot()).store)
        let window = try XCTUnwrap(wc.window)
        defer { window.close() }
        var goes = 0
        wc.onGo = { goes += 1 }
        let start = CartStartButton()
        var starts = 0
        start.onPress = { starts += 1 }
        wc.masthead.addSubview(start)
        var made: [String] = []
        wc.cueToolbar.onAdd = { _ in made.append("cue") }
        wc.sidebar.addNew = { isCart in made.append(isCart ? "cart" : "list") }
        wc.footer.onModeChange = { _ in made.append("mode") }
        let mode = wc.footer.modeSwitch
        // Hidden, its buttons are in no window, where nobody can press them.
        wc.setVisible(.sidebar, true)
        func pressAll() {
            wc.cueToolbar.add(group: 1, segment: 0)
            wc.sidebar.newListButton.performClick(nil)
            wc.sidebar.newCartButton.performClick(nil)
            mode.selectedSegment = 1
            _ = mode.sendAction(mode.action, to: mode.target)
        }
        let sheet = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100), styleMask: [.titled], backing: .buffered,
            defer: false)
        sheet.isReleasedWhenClosed = false
        window.beginSheet(sheet, completionHandler: nil)
        await assertEventually { window.attachedSheet === sheet }
        wc.masthead.goButton.performClick(nil)
        XCTAssertFalse(start.accessibilityPerformPress())
        XCTAssertEqual([goes, starts], [0, 0])
        pressAll()
        XCTAssertEqual(made, [])
        XCTAssertEqual(mode.selectedSegment, 0, "the switch still says the mode there is")
        window.endSheet(sheet)
        await assertEventually { window.attachedSheet == nil }
        wc.masthead.goButton.performClick(nil)
        XCTAssertTrue(start.accessibilityPerformPress())
        XCTAssertEqual([goes, starts], [1, 1])
        pressAll()
        XCTAssertEqual(made, ["cue", "list", "cart", "mode"])
    }

    /// A cue that breaks is told once with the reason; those that break in the next two seconds are one
    /// notice; one mended by then is none; what a playing cue does is never told.
    func testACueThatBreaksIsToldOnceAndAPlayingCueNever() async throws {
        listen()
        let h = try await H()
        let notices = SpokenNotices(store: h.store)
        var ends: [DispatchWorkItem] = []
        notices.schedule = { _, end in ends.append(end) }
        for state in ["pre_waiting", "running", "paused", "stopping", "idle"] {
            try h.runtime(#"{"type":"cue_state","cue":"\#(H.intro)","state":"\#(state)"}"#)
        }
        XCTAssertEqual(told, [])
        // As the engine says it: with the state.
        try h.runtime(
            problems(H.intro, "no_media") + #",{"type":"cue_state","cue":"\#(H.intro)","state":"broken"}"#)
        XCTAssertEqual(told.count, 1)
        let why = SpokenCue.oneLine(try XCTUnwrap(h.store.displayState(H.intro).detail))
        XCTAssertEqual(told.first, String(format: loc("spoken.broken"), "1 \u{00B7} Intro", why))
        // The same cue's problems told again are no news.
        try h.runtime(problems(H.intro, "no_media", "no_patch"))
        try h.runtime(problems(H.door, "no_media"))
        try h.runtime(problems(H.rain, "no_media"))
        try h.runtime(problems(H.radio, "no_media"))
        try h.runtime(problems(H.radio))
        XCTAssertEqual(told.count, 1, "\(told)")
        XCTAssertEqual(ends.count, 1)
        ends.first?.perform()
        XCTAssertEqual(told.last, String(format: loc("spoken.manyBroken"), "2"))
        XCTAssertEqual(told.count, 2)
        ends.last?.perform()
        XCTAssertEqual(told.count, 2, "nothing more to tell")
    }

    /// Show Mode on and off are told once each; with VoiceOver off nothing is, and what broke meanwhile is
    /// not told when it comes on.
    func testShowModeIsToldAndNothingWithoutAScreenReader() async throws {
        listen(false)
        let store = try Rig.offline(H.demoSnapshot()).store
        let wc = WorkspaceWindowController(store: store)
        defer { wc.window?.close() }
        func runtime(_ change: String) throws {
            let message = #"{"type":"runtime","seq":\#(store.runtimeSeq + 1),"changes":[\#(change)]}"#
            XCTAssertEqual(store.receive(try ServerMessage.decode(message)), .applied)
        }
        try runtime(problems(H.intro, "no_media"))
        wc.setShowMode(true)
        await assertEventually { store.showMode }
        wc.setShowMode(false)
        await assertEventually { !store.showMode }
        XCTAssertEqual(told, [])
        listen()
        wc.setShowMode(true)
        await assertEventually { store.showMode }
        wc.setShowMode(false)
        await assertEventually { !store.showMode }
        XCTAssertEqual(told, [loc("spoken.showModeOn"), loc("spoken.showModeOff")])
        try runtime(#"{"type":"cue_state","cue":"\#(H.door)","state":"running"}"#)
        XCTAssertEqual(told.count, 2, "\(told)")
        try runtime(problems(H.door, "no_media"))
        XCTAssertEqual(told.count, 3, "\(told)")
    }
}
