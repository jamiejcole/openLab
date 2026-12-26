// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// Add, delete, reorder, renumber, undo and redo on the real engine: where cues go
/// once the engine has made the edit, what the app refuses before sending, what the engine refuses,
/// and that Show Mode blocks every path.
@MainActor
final class CueEditingTests: XCTestCase {
    typealias H = CueListHarness

    /// The demo show open on the real engine, its list expanded, an editor on it.
    private func harness(_ show: String = "Demo") async throws -> (H, CueEditor, SendLog) {
        try await Self.harness(show)
    }

    static func harness(_ show: String = "Demo") async throws -> (H, CueEditor, SendLog) {
        let h = try await H(collapsed: false, rig: try await Rig.open(show))
        let editor = CueEditor(store: h.store, cueList: h.vc)
        let log = SendLog(h.rig)
        editor.notify = { log.notices.append($0) }
        editor.footnote = { log.notices.append($0) }
        return (h, editor, log)
    }

    /// What the client sent the engine after a mark (every command, transport, undo, redo and
    /// request takes a request id), and the notices the editor showed.
    @MainActor final class SendLog {
        let rig: Rig
        var notices: [String] = []
        private var mark: UInt64
        init(_ rig: Rig) {
            self.rig = rig
            mark = rig.client.nextRequestID
        }
        var sent: Int { Int(rig.client.nextRequestID - mark) }
        func reset() { mark = rig.client.nextRequestID }
    }

    /// Starts `cue` on the engine and waits until the store shows it in `state` (default running).
    static func start(_ h: H, _ cue: ModelID, until state: WireCueState = .running) async throws {
        guard case .success = await h.store.transport(.start(cue: cue)) else { return XCTFail("start") }
        try await h.rig.advance(0.05)
        await assertEventually("\(cue) is \(state)") { h.store.cueStates[cue]?.state == state }
    }

    /// Makes the store hold a cue the engine never had (as if its copy were behind the engine's): an
    /// edit that names it is one the engine refuses. A snapshot puts the store right again.
    static func phantom(_ h: H, _ id: ModelID = "00000000-0000-0000-0000-0000000000ee", index: Int) throws {
        try h.change(upserts: [try H.upsertJSON(h.cue(id.raw, "Ghost"), index: index)])
    }

    /// What goes over the wire: encoded and parsed back, so 1.0 and 1 compare as the engine sees them.
    private func wire(_ c: Command) throws -> JSONValue? { JSONValue.parse(try c.json.text()) }

    // MARK: Command shapes

    func testCommandShapesMatchCore() throws {
        let fixture = try Fixtures.json("client", "command_add_cue")["command"]?["commands"]?.arrayValue ?? []
        let cue = try XCTUnwrap(fixture[0]["cue"])
        XCTAssertEqual(
            Command.addCue(cue, list: "00000000-0000-0000-0000-000000000001", parent: nil, index: 0).json, fixture[0])
        XCTAssertEqual(Command.removeCue("00000000-0000-0000-0000-00000000000b").json, fixture[1])
        let id: ModelID = "a"
        let list: ModelID = "l"
        let cases: [(Command, String)] = [
            (.moveCue(id, index: 2), #"{"type":"move_cue","id":"a","index":2}"#),
            (
                .reparentCue(id, list: list, parent: "g", index: 1),
                #"{"type":"reparent_cue","id":"a","to":{"list":"l","parent":"g","index":1}}"#
            ),
            (
                .renumber([id], start: 1, increment: 0.5),
                #"{"type":"renumber","ids":["a"],"start":1.0,"increment":0.5}"#
            ),
        ]
        for (command, text) in cases { XCTAssertEqual(try wire(command), JSONValue.parse(text), text) }
        XCTAssertEqual(
            Command.transaction([.removeCue("a"), .removeCue("b")])?.json,
            JSONValue.parse(
                #"{"type":"transaction","commands":[{"type":"remove_cue","id":"a"},{"type":"remove_cue","id":"b"}]}"#))
        XCTAssertNil(Command.transaction([]))
    }

    func testEveryKindHasCoreShapedJSON() throws {
        let patch = try XCTUnwrap(
            try Fixtures.json("server", "welcome")["snapshot"]?["workspace"]?["patches"]?.arrayValue?.first)
        let model = try JSONDecoder().decode(ModelObject.self, from: Data(try patch.text().utf8))
        let desk = try XCTUnwrap(
            try Fixtures.json("server", "welcome")["snapshot"]?["workspace"]?["network_patches"]?.arrayValue?.first)
        let network = try JSONDecoder().decode(ModelObject.self, from: Data(try desk.text().utf8))
        for kind in NewCueKind.allCases {
            let cue = try XCTUnwrap(kind.cueJSON(id: "x", patch: model, networkPatch: network), "\(kind)")
            XCTAssertEqual(cue["kind"]?["type"]?.stringValue, kind.wireType)
            // The same top-level fields the fixture cue has.
            let fixture = try Fixtures.json("client", "command_add_cue")["command"]?["commands"]?.arrayValue?[0]["cue"]
            guard case .object(let keys) = cue, case .object(let want)? = fixture else { return XCTFail() }
            XCTAssertEqual(Set(keys.keys), Set(want.keys))
        }
        XCTAssertNil(NewCueKind.audio.cueJSON(id: "x", patch: nil), "an audio cue needs a patch")
        XCTAssertEqual(
            NewCueKind.audio.kindJSON(patch: model)?["levels"]?["outputs"]?.arrayValue?.count, 2,
            "one cue output per patch output")
        XCTAssertEqual(NewCueKind.goto.wireType, "go_to")
        XCTAssertEqual(CueToolbarView.kinds.flatMap { $0 }.compactMap { $0 }.count, NewCueKind.allCases.count)
    }

    /// A dropped file's `AddCue` (built as `addFiles` builds it) is the engine's golden fixture, which the
    /// engine's real-audio tests play and measure: file channel n on cue output n at 0 dB, so it is heard.
    func testNewAudioCueEncodesAsTheGoldenFixtureTheEnginePlays() throws {
        let patch = try XCTUnwrap(
            try Fixtures.json("server", "welcome")["snapshot"]?["workspace"]?["patches"]?.arrayValue?.first)
        let model = try JSONDecoder().decode(ModelObject.self, from: Data(try patch.text().utf8))
        let fixture = try XCTUnwrap(Fixtures.json("client", "command_add_new_audio_cue")["command"])
        var cue = try XCTUnwrap(NewCueKind.audio.cueJSON(id: "00000000-0000-0000-0000-00000000000d", patch: model))
        var kind = try XCTUnwrap(cue["kind"])
        kind.set("media", .string("/Volumes/Show/thunder.wav"))
        cue.set("kind", kind)
        let sent = Command.addCue(cue, list: "00000000-0000-0000-0000-000000000001", parent: nil, index: 0).json
        XCTAssertEqual(normalised(sent), normalised(fixture))
    }

    // MARK: Insertion

    func testInsertionPosition() async throws {
        let h = try await H(collapsed: false)
        let n = { (id: ModelID) in h.vc.node(id)! }
        let roots = h.vc.roots
        XCTAssertEqual(CueEditor.insertion(selected: [], roots: roots).index, 3)
        XCTAssertNil(CueEditor.insertion(selected: [], roots: roots).parent)
        let afterIntro = CueEditor.insertion(selected: [n(H.intro)], roots: roots)
        XCTAssertEqual(afterIntro.index, 1)
        XCTAssertNil(afterIntro.parent)
        // A selected group takes the cue in, as its last child.
        XCTAssertEqual(CueEditor.insertion(selected: [n(H.group)], roots: roots).index, 3)
        XCTAssertEqual(CueEditor.insertion(selected: [n(H.group)], roots: roots).parent, H.group)
        // Inside a group: after the last selected child.
        let inside = CueEditor.insertion(selected: [n(H.door), n(H.rain)], roots: roots)
        XCTAssertEqual(inside.parent, H.group)
        XCTAssertEqual(inside.index, 2)
    }

    func testAddSendsAddCueAfterTheSelectionAndSelectsIt() async throws {
        let (h, editor, log) = try await harness()
        h.vc.select([H.door])
        let added = await editor.add(.memo)
        let new = try XCTUnwrap(added)
        await assertEventually { h.vc.selectedIDs() == [new] }
        XCTAssertEqual(h.vc.node(H.group)?.children.map(\.id), [H.door, new, H.rain, H.radio])
        XCTAssertEqual(h.vc.node(new)?.cue.kindType, "memo")
        XCTAssertNotNil(h.vc.node(new)?.cue.number, "the engine numbered it (auto_number)")
        XCTAssertTrue(log.notices.isEmpty)
    }

    /// A new cue of every kind is accepted by the engine: it appears in the list as that kind, selected,
    /// and nothing is refused (a kind missing a field the engine requires adds no cue).
    func testANewCueOfEveryKindAppearsInTheListAndIsSelected() async throws {
        let (h, editor, log) = try await harness()
        for kind in NewCueKind.allCases {
            h.vc.select([H.intro])
            let added = await editor.add(kind)
            let new = try XCTUnwrap(added, "\(kind): \(log.notices)")
            await assertEventually("\(kind) selected") { h.vc.selectedIDs() == [new] }
            XCTAssertEqual(h.vc.node(new)?.cue.kindType, kind.wireType, "\(kind)")
            XCTAssertNotNil(h.cell("number", new), "\(kind) has a row")
            // Its row shows openLab's own drawing for the kind (not a text stand-in), on
            // the 16-point grid and read out as the kind's name.
            let icon = try XCTUnwrap(h.cell("status", new)).images[4]
            let style = try XCTUnwrap(CueKindStyle.typeStyle(kind: h.vc.node(new)?.cue.raw["kind"]), "\(kind)")
            XCTAssertNotNil(style.icon.drawing, "\(kind)")
            XCTAssertTrue(style.icon.resolvesToSymbol, "\(kind)")
            XCTAssertFalse(icon.isHidden, "\(kind)")
            XCTAssertEqual(icon.image?.size, NSSize(width: 16, height: 16), "\(kind)")
            XCTAssertEqual(icon.accessibilityLabel(), style.label, "\(kind)")
        }
        XCTAssertTrue(log.notices.isEmpty, "\(log.notices)")
    }

    /// Flow: a cue is selected and the inspector's type icon is the same drawing as its row's, read
    /// out as the same name: a cue of every kind, then a Group in every mode, its mode changed in the
    /// inspector itself.
    func testACueIsSelectedTheInspectorsTypeIconIsTheSameDrawing() async throws {
        let (h, editor, log) = try await harness()
        let inspector = InspectorViewController(store: h.store)
        _ = inspector.view
        func check(_ id: ModelID, _ what: String) async throws {
            let style = try XCTUnwrap(CueKindStyle.typeStyle(kind: h.store.model?.cue(id)?.raw["kind"]), what)
            XCTAssertNotNil(style.icon.drawing, what)
            await assertEventually("\(what): the inspector's drawing") {
                Icon.drawing(shownBy: inspector.kindIcon.image) == style.icon
            }
            XCTAssertEqual(inspector.kindIcon.image?.accessibilityDescription, style.label, what)
            XCTAssertEqual(inspector.kindIcon.image?.size, NSSize(width: 16, height: 16), what)
            let row = try XCTUnwrap(h.cell("status", id), what).images[4]
            XCTAssertEqual(Icon.drawing(shownBy: row.image), style.icon, "\(what): the row shows the same")
            XCTAssertEqual(row.accessibilityLabel(), style.label, what)
        }
        for kind in NewCueKind.allCases {
            h.vc.select([H.intro])
            let added = await editor.add(kind)
            let new = try XCTUnwrap(added, "\(kind): \(log.notices)")
            await assertEventually("\(kind) in the list") { h.vc.node(new) != nil }
            inspector.setSelection([new])
            try await check(new, "\(kind)")
        }
        let group = H.group
        inspector.setSelection([group])
        try await check(group, "timeline")
        let tab = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "mode" })
        inspector.tabView.selectTabViewItem(tab)
        for mode in InspectorViewController.groupModes.dropFirst() + ["timeline"] {
            inspector.groupModeRadios[try XCTUnwrap(InspectorViewController.groupModes.firstIndex(of: mode))]
                .performClick(nil)
            await assertEventually(mode) {
                h.store.model?.cue(group)?.raw["kind"]?["mode"]?["type"]?.stringValue == mode
            }
            try await check(group, mode)
        }
        XCTAssertTrue(log.notices.isEmpty, "\(log.notices)")
    }

    func testAddWithAGroupSelectedPutsTheCueInsideItLast() async throws {
        let (h, editor, _) = try await harness()
        h.vc.select([H.group])
        let added = await editor.add(.memo)
        let new = try XCTUnwrap(added)
        await assertEventually { h.vc.selectedIDs() == [new] }
        XCTAssertEqual(h.vc.node(H.group)?.children.map(\.id), [H.door, H.rain, H.radio, new])
    }

    // MARK: Group from the selection

    /// The cue list's shape, e.g. "0a 20[21 22] 0b", from the demo ids' last two characters; the
    /// new cue shows as "N".
    private func shape(_ nodes: [CueNode], new: ModelID?) -> String {
        nodes.map { n in
            let name = n.id == new ? "N" : String(n.id.raw.suffix(2))
            return n.isGroup ? "\(name)[\(shape(n.children, new: new))]" : name
        }.joined(separator: " ")
    }

    func testNewGroupTakesInScatteredSelectedCuesInListOrderAsOneUndoStep() async throws {
        let (h, editor, log) = try await harness()
        let before = shape(h.vc.roots, new: nil)
        XCTAssertEqual(before, "0a 0b 20[21 22 23]")
        // Picked bottom first and from different parents: they still go in list order, at the
        // first one's place.
        h.vc.select([H.door, H.intro])
        let added = await editor.add(.group)
        let new = try XCTUnwrap(added)
        await assertEventually { h.vc.selectedIDs() == [new] }
        XCTAssertEqual(shape(h.vc.roots, new: new), "N[0a 21] 0b 20[22 23]")
        XCTAssertEqual(h.vc.node(new)?.cue.kindType, "group")
        XCTAssertTrue(log.notices.isEmpty)
        // One undo step takes the whole of it back.
        await editor.undo()
        await assertEventually { shape(h.vc.roots, new: new) == before }
        XCTAssertNil(h.vc.node(new))
    }

    func testNewGroupTakesInContiguousCuesInsideAGroupWhereTheFirstWas() async throws {
        let (h, editor, _) = try await harness()
        h.vc.select([H.door, H.rain])
        let added = await editor.add(.group)
        let new = try XCTUnwrap(added)
        await assertEventually { h.vc.selectedIDs() == [new] }
        XCTAssertEqual(shape(h.vc.roots, new: new), "0a 0b 20[N[21 22] 23]")
    }

    func testNewGroupWithAGroupAndItsOwnChildSelectedTakesTheGroupWhole() async throws {
        let (h, editor, _) = try await harness()
        h.vc.select([H.group, H.rain])
        let added = await editor.add(.group)
        let new = try XCTUnwrap(added)
        await assertEventually { h.vc.selectedIDs() == [new] }
        XCTAssertEqual(shape(h.vc.roots, new: new), "0a 0b N[20[21 22 23]]")
    }

    func testNewGroupAroundARunningCueSendsOnlyTheEditAndIsNotRefused() async throws {
        let (h, editor, log) = try await harness()
        try await Self.start(h, H.intro)
        h.vc.select([H.intro, H.fade])
        let added = await editor.add(.group)
        let new = try XCTUnwrap(added)
        XCTAssertTrue(log.notices.isEmpty)
        await assertEventually { h.vc.node(new)?.children.map(\.id) == [H.intro, H.fade] }
        // No stop or restart went with the edit: Intro plays on inside the new group.
        try await h.rig.advance(0.1)
        XCTAssertEqual(h.store.cueStates[H.intro]?.state, .running)
    }

    func testNewGroupWithOneCueSelectedIsAnEmptyGroupAfterIt() async throws {
        let (h, editor, _) = try await harness()
        h.vc.select([H.intro])
        let added = await editor.add(.group)
        let new = try XCTUnwrap(added)
        await assertEventually { h.vc.selectedIDs() == [new] }
        XCTAssertEqual(shape(h.vc.roots, new: new), "0a N[] 0b 20[21 22 23]")
        // With only a Group selected, the new group goes inside it as its last child (#435).
        h.vc.select([H.group])
        let innerAdded = await editor.add(.group)
        let inner = try XCTUnwrap(innerAdded)
        await assertEventually { h.vc.selectedIDs() == [inner] }
        XCTAssertEqual(h.vc.node(H.group)?.children.map(\.id), [H.door, H.rain, H.radio, inner])
        XCTAssertEqual(h.vc.node(inner)?.cue.kindType, "group")
    }

    func testNewGroupRefusedByTheEngineLeavesTheListAndSaysWhy() async throws {
        let (h, editor, log) = try await harness()
        // The store holds a cue the engine does not have; grouping it is refused, whole.
        let ghost: ModelID = "00000000-0000-0000-0000-0000000000ee"
        try Self.phantom(h, ghost, index: 1)
        h.vc.select([H.intro, ghost])
        let new = await editor.add(.group)
        XCTAssertNil(new)
        XCTAssertEqual(log.notices.count, 1)
        XCTAssertTrue(log.notices[0].contains("does not exist"), log.notices[0])
        // The engine's list is as it was: nothing of the group was made.
        h.rig.client.requestSnapshot()
        await assertEventually { shape(h.vc.roots, new: nil) == "0a 0b 20[21 22 23]" }
    }

    /// The app refuses this itself (no engine is involved): an Audio cue needs a patch to play to.
    func testAddAudioWithoutAPatchIsRefusedWithAMessage() async throws {
        var snapshot = try H.demoSnapshot()
        snapshot["workspace"]?.set("patches", .array([]))
        let h = try await H(snapshot: snapshot)
        let editor = CueEditor(store: h.store, cueList: h.vc)
        var notices: [String] = []
        editor.notify = { notices.append($0) }
        let id = await editor.add(.audio)
        XCTAssertNil(id)
        XCTAssertEqual(notices, [loc("edit.error.noPatch")], "refused before anything is sent")
    }

    /// A Timecode cue plays on an audio patch too: with none it is refused with its own words, not the Audio cue's.
    func testAddTimecodeWithoutAPatchIsRefusedWithItsOwnMessage() async throws {
        var snapshot = try H.demoSnapshot()
        snapshot["workspace"]?.set("patches", .array([]))
        let h = try await H(snapshot: snapshot)
        let editor = CueEditor(store: h.store, cueList: h.vc)
        var notices: [String] = []
        editor.notify = { notices.append($0) }
        let id = await editor.add(.timecode)
        XCTAssertNil(id)
        XCTAssertEqual(notices, [loc("edit.error.noPatchTimecode")], "refused before anything is sent")
        XCTAssertFalse(loc("edit.error.noPatchTimecode").contains("Audio cue"))
    }

    func testAddNetworkCueUsesTheFirstNetworkPatchAndIsSelected() async throws {
        let (h, editor, log) = try await harness()
        let desk = try XCTUnwrap(h.store.model?.networkPatches.first)
        let added = await editor.add(.network)
        let id = try XCTUnwrap(added)
        await assertEventually { h.vc.selectedIDs() == [id] }
        let kind = try XCTUnwrap(h.vc.node(id)?.cue.raw["kind"])
        XCTAssertEqual(kind["type"]?.stringValue, "network")
        XCTAssertEqual(kind["destination"]?.stringValue, desk.id.raw)
        XCTAssertEqual(kind["address"]?.stringValue, "")
        XCTAssertEqual(kind["args"], .array([]))
        XCTAssertEqual(h.store.model?.networkPatches.count, 1, "an existing destination needs no new patch")
        XCTAssertTrue(log.notices.isEmpty)
    }

    func testAddNetworkCueWithNoNetworkPatchAddsADefaultOneInTheSameStep() async throws {
        let (h, editor, log) = try await harness("Second")
        // The empty show's one destination is removed first.
        let desk = try XCTUnwrap(h.store.model?.networkPatches.first)
        let removed = await h.store.send(
            command: Command(.object(["type": .string("remove_network_patch"), "id": .string(desk.id.raw)])))
        guard case .success = removed else { return XCTFail("\(removed)") }
        await assertEventually { h.store.model?.networkPatches.isEmpty == true }
        let added = await editor.add(.network)
        let id = try XCTUnwrap(added)
        await assertEventually { h.vc.node(id) != nil }
        XCTAssertTrue(log.notices.isEmpty)
        let patch = try XCTUnwrap(h.store.model?.networkPatches.first)
        XCTAssertEqual(h.vc.node(id)?.cue.raw["kind"]?["destination"]?.stringValue, patch.id.raw)
        // What the engine stored is the engine's golden message, which its tests play: all but the
        // app's random ids.
        let golden = try XCTUnwrap(try Fixtures.json("client", "command_add_new_network_cue")["command"])
        let want = try XCTUnwrap(golden["commands"]?.arrayValue)
        var stored = patch.raw
        stored.set("id", try XCTUnwrap(want[0]["patch"]?["id"]))
        XCTAssertEqual(stored, want[0]["patch"])
        XCTAssertEqual(patch.raw["name"]?.stringValue, loc("edit.networkPatch.defaultName"))
        var kind = try XCTUnwrap(h.vc.node(id)?.cue.raw["kind"])
        kind.set("destination", try XCTUnwrap(want[0]["patch"]?["id"]))
        XCTAssertEqual(kind, want[1]["cue"]?["kind"])
        // One command, so one undo step: undo takes the cue and the patch back.
        await editor.undo()
        await assertEventually { h.vc.node(id) == nil && h.store.model?.networkPatches.isEmpty == true }
    }

    func testNetworkIsOnTheToolbarAndTheCuesMenuAtCmd8() throws {
        XCTAssertTrue(CueToolbarView.kinds.flatMap { $0 }.contains(.network))
        let cues = MainMenu.make().cues
        let entry = try XCTUnwrap(cues.items.first { ($0.representedObject as? String) == "network" })
        XCTAssertEqual(entry.keyEquivalent, "8")
        XCTAssertEqual(entry.keyEquivalentModifierMask, [.command])
        XCTAssertEqual(entry.action, #selector(AppDelegate.newCue(_:)))
        XCTAssertEqual(cues.items.filter { $0.keyEquivalent == "8" }.count, 1)
    }

    // MARK: Delete

    func testDeleteSendsOneTransactionAndSkipsChildrenOfADeletedGroup() async throws {
        let (h, editor, log) = try await harness()
        let before = shape(h.vc.roots, new: nil)
        h.vc.select([H.group, H.door, H.fade])
        await editor.deleteSelection()
        await assertEventually { shape(h.vc.roots, new: nil) == "0a" }
        XCTAssertTrue(log.notices.isEmpty, "the child of the deleted group is not deleted again (refused)")
        // One transaction: one undo brings all of it back.
        await editor.undo()
        await assertEventually { shape(h.vc.roots, new: nil) == before }
    }

    func testDeleteOfASingleCueIsPlainRemoveAndSelectionMovesOn() async throws {
        let (h, editor, _) = try await harness()
        h.vc.select([H.fade])
        await editor.deleteSelection()
        await assertEventually { h.vc.node(H.fade) == nil && h.vc.selectedIDs() == [H.group] }
    }

    /// A cue in any live state is deleted at once, with no question: it stops, leaves Active Cues,
    /// and Undo brings it back idle.
    func testDeleteOfALiveCueStopsItWithNoAlertAndUndoPutsItBackIdle() async throws {
        for state in [WireCueState.running, .paused, .stopping, .fading, .preWaiting] {
            let (h, editor, log) = try await harness()
            switch state {
            case .paused:
                try await Self.start(h, H.rain)
                _ = await h.store.transport(.pause(cue: H.rain))
                try await h.rig.advance(0.05)
            case .fading:
                // The demo's Fade cue, aimed at Rain, moving its levels.
                _ = await h.store.send(command: .setProperty(H.fade, .target(H.rain)))
                try await Self.start(h, H.rain)
                _ = await h.store.transport(.start(cue: H.fade))
                try await h.rig.advance(0.05)
            case .stopping:
                try await Self.start(h, H.rain)
                _ = await h.store.transport(.stop(cue: H.rain, fadeOut: FadeSpec(duration: 5, curve: "linear")))
                try await h.rig.advance(0.05)
            case .preWaiting:
                _ = await h.store.send(command: .setProperty(H.rain, .preWait(5)))
                _ = await h.store.transport(.start(cue: H.rain))
                try await h.rig.advance(0.05)
            default:
                try await Self.start(h, H.rain)
            }
            await assertEventually("Rain is \(state)") { h.store.cueStates[H.rain]?.state == state }
            log.reset()
            let warningRows = WarningRows.make(store: h.store).count
            // The fading cue is the Fade; Rain, which it moves, goes on playing.
            let victim = state == .fading ? H.fade : H.rain
            let others = state == .fading ? Set([H.rain]) : []
            h.vc.select([victim])
            await editor.deleteSelection()
            await assertEventually("\(state): the cue is gone") { h.vc.node(victim) == nil }
            try await h.rig.advance(0.05)
            await assertEventually("\(state): nothing live but \(others.count) other") {
                Set(h.store.cueStates.filter { $0.value.state.isActive }.map(\.key)) == others
            }
            XCTAssertTrue(log.notices.isEmpty, "\(state): no alert, got \(log.notices)")
            XCTAssertEqual(WarningRows.make(store: h.store).count, warningRows, "\(state): deleting posts no warning")
            await editor.undo()
            await assertEventually("\(state): Undo puts it back") { h.vc.node(victim) != nil }
            try await h.rig.advance(0.05)
            XCTAssertEqual(WarningRows.make(store: h.store).count, warningRows, "\(state): Undo posts none either")
            XCTAssertEqual(
                Set(h.store.cueStates.filter { $0.value.state.isActive }.map(\.key)), others, "\(state): back idle")
        }
    }

    func testDeleteOfAGroupWithARunningChildStopsTheChildAndGroup() async throws {
        let (h, editor, log) = try await harness()
        try await Self.start(h, H.rain)
        h.vc.select([H.group])
        await editor.deleteSelection()
        await assertEventually { h.vc.node(H.group) == nil }
        try await h.rig.advance(0.05)
        await assertEventually { !h.store.cueStates.values.contains { $0.state.isActive } }
        XCTAssertTrue(log.notices.isEmpty)
    }

    func testDeleteWhilePreviewingStopsThePreview() async throws {
        let (h, editor, log) = try await harness()
        _ = await h.store.transport(.preview(cue: H.intro))
        try await h.rig.advance(0.05)
        await assertEventually { h.store.previewing.contains(H.intro) }
        h.vc.select([H.intro])
        await editor.deleteSelection()
        await assertEventually { h.vc.node(H.intro) == nil }
        try await h.rig.advance(0.05)
        await assertEventually { !h.store.previewing.contains(H.intro) }
        XCTAssertTrue(log.notices.isEmpty)
    }

    func testDeleteOfIdleAndLoadedCuesIsAllowed() async throws {
        let (h, editor, log) = try await harness()
        _ = await h.store.transport(.load(cue: H.door, at: 0))
        try await h.rig.advance(0.05)
        await assertEventually { h.store.cueStates[H.door]?.state == .loaded }
        h.vc.select([H.door])
        await editor.deleteSelection()
        await assertEventually { h.vc.node(H.door) == nil }
        XCTAssertTrue(log.notices.isEmpty)
    }

    // MARK: Reorder

    func testDropValidationRefusesOwnDescendants() async throws {
        let h = try await H(collapsed: false)
        let n = { (id: ModelID) in h.vc.node(id)! }
        XCTAssertFalse(CueEditor.canDrop([n(H.group)], into: n(H.group)), "into itself")
        XCTAssertFalse(CueEditor.canDrop([n(H.group)], into: n(H.door)), "into a child")
        XCTAssertFalse(CueEditor.canDrop([n(H.intro), n(H.group)], into: n(H.rain)))
        XCTAssertTrue(CueEditor.canDrop([n(H.door)], into: n(H.group)))
        XCTAssertTrue(CueEditor.canDrop([n(H.group)], into: nil))
        XCTAssertFalse(CueEditor.canDrop([], into: nil))
    }

    func testMoveCommandsWithinAndBetweenGroups() async throws {
        let h = try await H(collapsed: false)
        let n = { (id: ModelID) in h.vc.node(id)! }
        let list = ModelID(H.list)
        // Intro to the end of the top level: after the others have shifted, index 2.
        XCTAssertEqual(
            CueEditor.moveCommands(list: list, dragged: [n(H.intro)], parent: nil, index: 3, roots: h.vc.roots)
                .map(\.json), [Command.moveCue(H.intro, index: 2).json])
        // Fade into the group before Rain.
        XCTAssertEqual(
            CueEditor.moveCommands(list: list, dragged: [n(H.fade)], parent: n(H.group), index: 1, roots: h.vc.roots)
                .map(\.json), [Command.reparentCue(H.fade, list: list, parent: H.group, index: 1).json])
        // Rain out of the group to the top, before Intro.
        XCTAssertEqual(
            CueEditor.moveCommands(list: list, dragged: [n(H.rain)], parent: nil, index: 0, roots: h.vc.roots)
                .map(\.json), [Command.reparentCue(H.rain, list: list, parent: nil, index: 0).json])
        // Two cues dragged together keep their order and land together.
        let two = CueEditor.moveCommands(
            list: list, dragged: [n(H.door), n(H.radio)], parent: n(H.group), index: 2, roots: h.vc.roots
        ).map(\.json)
        XCTAssertEqual(two, [Command.moveCue(H.door, index: 2).json, Command.moveCue(H.radio, index: 2).json])
    }

    func testMoveSendsOneUndoStep() async throws {
        let (h, editor, log) = try await harness()
        let before = shape(h.vc.roots, new: nil)
        await editor.move([H.door, H.rain], to: nil, at: 0)
        await assertEventually { shape(h.vc.roots, new: nil) == "21 22 0a 0b 20[23]" }
        await editor.undo()
        await assertEventually { shape(h.vc.roots, new: nil) == before }
        // Dropping the group into itself is refused before anything is sent.
        log.reset()
        await editor.move([H.group], to: H.radio, at: 0)
        await editor.move([H.group], to: H.group, at: 0)
        XCTAssertEqual(log.sent, 0)
        XCTAssertEqual(shape(h.vc.roots, new: nil), before)
    }

    func testMoveSelectionByOneKeepsBlockedCuesInPlace() async throws {
        let (h, editor, log) = try await harness()
        h.vc.select([H.door, H.rain])
        await editor.moveSelection(by: -1)  // Door is first already: only Rain stays behind it
        XCTAssertEqual(log.sent, 0, "a selection already at the top does not move")
        h.vc.select([H.rain, H.radio])
        await editor.moveSelection(by: -1)
        await assertEventually { h.vc.node(H.group)?.children.map(\.id) == [H.rain, H.radio, H.door] }
    }

    // MARK: Renumber, undo, redo

    func testRenumberSendsTheSelectionAndRefusesBadValues() async throws {
        let (h, editor, log) = try await harness()
        h.vc.select([H.intro, H.fade])
        await editor.renumberSelection(start: 10, increment: 5)
        await assertEventually { h.vc.node(H.intro)?.cue.number == "10" && h.vc.node(H.fade)?.cue.number == "15" }
        log.reset()
        for (s, i) in [(-1.0, 1.0), (1.0, 0.0), (1.0, -1.0), (.nan, 1.0), (1.0, .infinity)] {
            await editor.renumberSelection(start: s, increment: i)
        }
        XCTAssertEqual(log.sent, 0)
        XCTAssertEqual(log.notices.count, 5)
        XCTAssertEqual(h.vc.node(H.intro)?.cue.number, "10")
    }

    func testUndoAndRedoAreEngineMessagesAndFollowDocumentState() async throws {
        let (h, editor, _) = try await harness()
        XCTAssertEqual(editor.canUndo, h.store.document?.canUndo, "enabled from the engine's document state")
        XCTAssertEqual(editor.canRedo, h.store.document?.canRedo)
        XCTAssertFalse(editor.canUndo, "a show just opened has nothing to undo")
        h.vc.select([H.fade])
        await editor.deleteSelection()
        await assertEventually { editor.canUndo && h.vc.node(H.fade) == nil }
        XCTAssertFalse(editor.canRedo)
        await editor.undo()
        await assertEventually { editor.canRedo && h.vc.node(H.fade) != nil }
        XCTAssertFalse(editor.canUndo)
        await editor.redo()
        await assertEventually { h.vc.node(H.fade) == nil && editor.canUndo && !editor.canRedo }
    }

    /// A second list, "Other", of three memos with its playhead and selection on the second, shown for the
    /// list the edit was asked in.
    private let other: ModelID = "00000000-0000-0000-0000-0000000000c1"
    private let others: [ModelID] = (2...4).map { ModelID("00000000-0000-0000-0000-0000000000c\($0)") }

    private func addOther(_ h: H) async throws {
        var commands: [Command] = [.addCueList(id: other, name: "Other", index: 1)]
        for (n, id) in others.enumerated() {
            commands.append(
                .addCue(
                    try XCTUnwrap(NewCueKind.memo.cueJSON(id: id, patch: nil)), list: other, parent: nil, index: n))
        }
        guard let all = Command.transaction(commands), case .success = await h.store.send(command: all),
            case .success = await h.store.transport(.setPlayhead(list: other, cue: others[1]))
        else { return XCTFail("the second list") }
        await assertEventually { h.store.engineHeads[self.other] == self.others[1] }
    }

    /// The operator shows another list while the engine still has an edit of the first one: the answer
    /// selects nothing in the list now shown, so its playhead stays and the next GO starts the cue that
    /// stood by.
    func testAnEditAnsweredAfterAnotherListIsShownLeavesThatListsSelectionAndPlayhead() async throws {
        let tone = FileManager.default.temporaryDirectory.appendingPathComponent("late-\(UUID().uuidString).wav")
        try Data().write(to: tone)
        defer { try? FileManager.default.removeItem(at: tone) }
        let edits: [(name: String, before: (CueEditor) async -> Void, edit: (CueEditor) async -> Void)] = [
            (
                "redo",
                { e in
                    await e.add(.memo)
                    await e.undo()
                }, { await $0.redo() }
            ),
            ("paste", { _ = await $0.copySelection(of: [H.intro, H.fade]) }, { await $0.paste(after: [H.intro]) }),
            ("add", { _ in }, { await $0.add(.memo) }),
            ("files dropped", { _ in }, { await $0.addFiles([tone], parent: nil, index: 0) }),
            ("delete", { _ in }, { await $0.deleteSelection(of: [H.fade]) }),
        ]
        for (name, before, edit) in edits {
            let (h, editor, log) = try await harness()
            editor.pasteboard = NSPasteboard(name: NSPasteboard.Name("late-\(UUID().uuidString)"))
            defer { editor.pasteboard.releaseGlobally() }
            try await addOther(h)
            h.vc.selectAsUser([H.fade])
            await before(editor)
            await h.rig.sync()
            let cues = h.vc.nodeIDs
            h.rig.wire.holdResults = true
            let asked = Task { await edit(editor) }
            await assertEventually("\(name): the edit is drawn, its answer held") { h.vc.nodeIDs != cues }
            h.vc.showList(other)
            h.rig.wire.holdResults = false
            h.rig.wire.releaseResults()
            await asked.value
            await h.rig.sync()
            await assertEventually("\(name): that list's own selection") { h.vc.selectedIDs() == [self.others[1]] }
            XCTAssertEqual(h.store.engineHeads[other], others[1], "\(name): GO's cue stays")
            XCTAssertEqual(log.notices, [], name)
        }
    }

    /// Another list comes up while what was typed is still being saved for an edit: the edit is not made in
    /// the list now shown (a Delete would take that list's selected cue).
    func testAnEditWhoseListIsGoneBeforeItBeginsTouchesNothing() async throws {
        let edits: [(name: String, edit: (CueEditor) async -> Void)] = [
            ("delete", { await $0.deleteSelection() }), ("cut", { await $0.cutSelection() }),
            ("paste", { await $0.paste() }), ("add", { await $0.add(.memo) }),
            ("move", { await $0.moveSelection(by: 1) }), ("numbers", { await $0.deleteNumbers() }),
            ("renumber", { await $0.renumberSelection(start: 1, increment: 1) }),
        ]
        let (h, editor, log) = try await harness()
        editor.pasteboard = NSPasteboard(name: NSPasteboard.Name("late-\(UUID().uuidString)"))
        defer { editor.pasteboard.releaseGlobally() }
        try await addOther(h)
        let main = try XCTUnwrap(h.vc.listID)
        h.vc.selectAsUser([H.fade])
        _ = await editor.copySelection()
        for (name, edit) in edits {
            h.vc.showList(main)
            await h.rig.sync()
            log.reset()
            editor.commitPending = { [other] in
                h.vc.showList(other)
                return true
            }
            await edit(editor)
            XCTAssertEqual(log.sent, 0, "\(name): nothing is sent")
            await assertEventually(name) { h.vc.selectedIDs() == [self.others[1]] }
        }
    }

    func testAnEngineRefusalIsShown() async throws {
        let (h, editor, log) = try await harness()
        let ghost: ModelID = "00000000-0000-0000-0000-0000000000ee"
        try Self.phantom(h, ghost, index: 1)
        h.vc.select([ghost])
        await editor.deleteSelection()
        XCTAssertEqual(log.notices.count, 1)
        XCTAssertTrue(log.notices[0].contains("does not exist"), log.notices[0])
    }

    // MARK: Show Mode

    func testShowModeBlocksEveryEditPath() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        wc.cueList.view.frame = NSRect(x: 0, y: 0, width: 800, height: 400)
        let ids = wc.cueList.roots.map(\.id)
        let first = try XCTUnwrap(ids.first)
        wc.cueList.select([first])
        // The row's menu, as a right-click makes it: whether each of its edits can be chosen.
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.setString("{}", forType: CueEditor.pasteType)
        wc.cueList.pasteboard = board
        func rowEdits() throws -> [String: Bool] {
            let menu = NSMenu()
            wc.cueList.prepareRowMenu(
                menu, row: wc.cueList.outlineView.row(forItem: try XCTUnwrap(wc.cueList.node(first))))
            var found: [String: Bool] = [:]
            for item in [CueRowMenu.Item.cut, .copy, .paste, .delete] {
                let tag = CueRowMenu.Item.allCases.firstIndex(of: item)
                found["\(item)"] = try XCTUnwrap(menu.items.first { $0.tag == tag }).isEnabled
            }
            let edit = try XCTUnwrap(menu.items.first { $0.title == loc("cuelist.menu.edit") }?.submenu)
            let colour = try XCTUnwrap(edit.items.first { $0.title == loc("inspector.colour") })
            let red = try XCTUnwrap(colour.submenu?.items.first { $0.title == loc("cue.colour.red") })
            let second = try XCTUnwrap(
                colour.submenu?.items.first { $0.title == loc("cuelist.menu.secondColour") })
            found["colour"] = colour.isEnabled
            found["red"] = red.isEnabled
            found["second colour"] = second.isEnabled
            return found
        }
        let before = try rowEdits()
        XCTAssertEqual(before.filter { !$0.value }.map(\.key), [], "all can be chosen while editing")
        wc.setShowMode(true)
        await assertEventually { rig.store.document?.showMode == true }
        XCTAssertEqual(try rowEdits().filter(\.value).map(\.key), [], "the row's menu is grey")
        let log = SendLog(rig)
        let revision = rig.store.revision
        let e = wc.editor
        XCTAssertTrue(wc.cueList.isEditLocked)
        XCTAssertTrue(wc.cueToolbar.segmentedControls.allSatisfy { !$0.isEnabled })
        for kind in NewCueKind.allCases { await e.add(kind) }
        wc.cueList.select(Array(ids.prefix(2)))
        await e.add(.group)
        wc.cueList.select([first])
        await e.deleteSelection()
        await e.moveSelection(by: 1)
        await e.move([first], to: nil, at: 0)
        await e.renumberSelection(start: 1, increment: 1)
        await e.undo()
        await e.redo()
        wc.cueToolbar.onAdd?(.memo)
        XCTAssertFalse(e.canUndo)
        XCTAssertFalse(e.canRedo)
        XCTAssertNil(
            wc.cueList.outlineView(
                wc.cueList.outlineView, pasteboardWriterForItem: try XCTUnwrap(wc.cueList.node(first))))
        for _ in 0..<50 { await Task.yield() }  // let any stray Task run
        XCTAssertEqual(log.sent, 0, "nothing reached the engine")
        await rig.sync()
        XCTAssertEqual(rig.store.revision, revision, "and the engine changed nothing")
        wc.setShowMode(false)
        XCTAssertFalse(wc.cueList.isEditLocked)
        XCTAssertNotNil(
            wc.cueList.outlineView(
                wc.cueList.outlineView, pasteboardWriterForItem: try XCTUnwrap(wc.cueList.node(first))))
    }

    func testTextUndoNeverFallsThroughToTheWorkspace() {
        XCTAssertNil(CueEditor.textUndo(nil, redo: false), "no text editing: the workspace undoes")
        let text = NSTextView()  // not in a window, so its undo stack is empty
        XCTAssertEqual(CueEditor.textUndo(text, redo: false), false)
        XCTAssertEqual(CueEditor.textUndo(text, redo: true), false)
    }

    func testToolbarButtonsAskForTheirKind() throws {
        let toolbar = CueToolbarView()
        var asked: [NewCueKind] = []
        toolbar.onAdd = { asked.append($0) }
        toolbar.add(group: 1, segment: 0)
        toolbar.add(group: 5, segment: 11)
        toolbar.add(group: 4, segment: 0)
        toolbar.add(group: 2, segment: 0)
        XCTAssertEqual(asked, [.audio, .memo, .network, .video])
        toolbar.isLocked = true
        toolbar.add(group: 1, segment: 0)  // even if a control were live, a locked toolbar adds nothing
        XCTAssertEqual(asked, [.audio, .memo, .network, .video])
        // Every button adds a cue: none is there for a kind the model does not have.
        XCTAssertTrue(CueToolbarView.kinds.allSatisfy { $0.allSatisfy { $0 != nil } })
    }

    /// A real press and release on a button adds its cue: the momentary control reads no selected
    /// segment once its own tracking ends, so the click has to carry the segment.
    func testAClickOnAToolbarButtonAddsItsKind() throws {
        let toolbar = CueToolbarView(frame: NSRect(x: 0, y: 0, width: 900, height: 40))
        let window = NSWindow(
            contentRect: toolbar.frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        window.contentView = toolbar
        toolbar.layoutSubtreeIfNeeded()
        var asked: [NewCueKind] = []
        toolbar.onAdd = { asked.append($0) }
        // Audio is the first of its group's two buttons (Mic beside it).
        let audio = toolbar.segmentedControls[1]
        let at = audio.convert(NSPoint(x: audio.bounds.minX + audio.bounds.width / 4, y: audio.bounds.midY), to: nil)
        func mouse(_ type: NSEvent.EventType) -> NSEvent? {
            NSEvent.mouseEvent(
                with: type, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)
        }
        let down = try XCTUnwrap(mouse(.leftMouseDown))
        window.postEvent(try XCTUnwrap(mouse(.leftMouseUp)), atStart: false)
        audio.mouseDown(with: down)
        XCTAssertEqual(asked, [.audio])
    }

    func testCuesMenuKeysFollowQLab() {
        let cues = MainMenu.make().cues
        let keys = Dictionary(
            uniqueKeysWithValues: cues.items.compactMap { i in
                (i.representedObject as? String).map { ($0, i.keyEquivalent) }
            })
        XCTAssertEqual(keys["group"], "0")
        XCTAssertEqual(keys["audio"], "1")
        XCTAssertEqual(keys["mic"], "2")
        XCTAssertEqual(keys["video"], "3")
        XCTAssertEqual(keys["text"], "5")
        XCTAssertEqual(keys["fade"], "7")
        XCTAssertEqual(keys["network"], "8")
        XCTAssertEqual(keys["midi"], "9")
        // Types QLab gives no menu key (or that openLab alone has) stay unbound.
        for kind in NewCueKind.allCases
        where ![.group, .audio, .mic, .video, .text, .fade, .network, .midi].contains(kind) {
            XCTAssertEqual(keys[kind.rawValue], "", "\(kind)")
        }
        let edit = MainMenu.make().edit
        let delete = edit.items.first { $0.action == #selector(AppDelegate.deleteCues(_:)) }
        XCTAssertEqual(delete?.keyEquivalent, "\u{8}")
        XCTAssertEqual(delete?.keyEquivalentModifierMask, [.command])
    }

    // MARK: Row menu: second colour, the file's own app, the missing-file search

    /// The row menu of `id` as a right-click builds it, its submenus walked for the item titled `title`.
    private func rowMenuItem(_ h: H, _ id: ModelID, _ path: [String]) throws -> NSMenuItem {
        let menu = NSMenu()
        h.vc.prepareRowMenu(menu, row: h.spy.row(forItem: try XCTUnwrap(h.vc.node(id))))
        var current: NSMenuItem?
        var items = menu.items
        for title in path {
            current = try XCTUnwrap(items.first { $0.title == title }, "\(title) in \(path)")
            items = current?.submenu?.items ?? []
        }
        return try XCTUnwrap(current)
    }

    private func choose(_ item: NSMenuItem) async {
        _ = item.target?.perform(item.action, with: item)
        for _ in 0..<50 { await Task.yield() }
    }

    /// Right-click a cue row, Edit, Color: the second colour is chosen there as in the inspector,
    /// the switch shows it is on and turns it off again, one undo step each.
    func testRowMenuColourSubmenuSetsAndClearsTheSecondColourLikeTheInspector() async throws {
        let (h, editor, _) = try await harness()
        h.vc.editor = editor
        let colour = [loc("cuelist.menu.edit"), loc("inspector.colour")]
        let switchTitle = loc("cuelist.menu.secondColourSwitch")
        let secondTitle = loc("cuelist.menu.secondColour")
        XCTAssertEqual(try rowMenuItem(h, H.door, colour + [switchTitle]).state, .off)
        XCTAssertFalse(try rowMenuItem(h, H.door, colour + [switchTitle]).isEnabled, "nothing to switch off yet")
        let red = try rowMenuItem(h, H.door, colour + [secondTitle, loc("cue.colour.red")])
        XCTAssertTrue(red.isEnabled)
        await choose(red)
        await assertEventually { h.store.model?.cue(H.door)?.raw["second_color"]?.stringValue == "red" }
        // The menu now shows it: the switch is on, red is the marked second colour.
        XCTAssertEqual(try rowMenuItem(h, H.door, colour + [switchTitle]).state, .on)
        XCTAssertEqual(try rowMenuItem(h, H.door, colour + [secondTitle, loc("cue.colour.red")]).state, .on)
        // The first colour is its own and untouched.
        XCTAssertEqual(h.store.model?.cue(H.door)?.raw["color"]?.stringValue ?? "none", "none")
        await choose(try rowMenuItem(h, H.door, colour + [switchTitle]))
        await assertEventually { h.store.model?.cue(H.door)?.raw["second_color"]?.stringValue == "none" }
        guard case .success = await h.store.undo() else { return XCTFail("undo") }
        await assertEventually { h.store.model?.cue(H.door)?.raw["second_color"]?.stringValue == "red" }
        guard case .success = await h.store.undo() else { return XCTFail("undo") }
        await assertEventually { h.store.model?.cue(H.door)?.raw["second_color"]?.stringValue == "none" }
    }

    /// Show Mode greys the second colour items with the rest of the Edit submenu.
    func testRowMenuSecondColourIsGreyInShowMode() async throws {
        let (h, editor, _) = try await harness()
        h.vc.editor = editor
        h.vc.isEditLocked = true  // as the window sets it
        let colour = [loc("cuelist.menu.edit"), loc("inspector.colour")]
        XCTAssertFalse(try rowMenuItem(h, H.door, colour).isEnabled)
        XCTAssertFalse(try rowMenuItem(h, H.door, colour + [loc("cuelist.menu.secondColour")]).isEnabled)
    }

    /// A cue with a file target: Open in its default app opens that file; a cue with no file has no such item enabled.
    func testRowMenuOpensTheCuesFileInItsDefaultApp() async throws {
        let (h, editor, _) = try await harness()
        h.vc.editor = editor
        var opened: [URL] = []
        h.vc.opener = { opened.append($0) }
        let id = "00000000-0000-0000-0000-0000000000c1"
        try h.change(upserts: [
            try H.upsertJSON(h.cue(id, "File", kind: TestSnapshots.audioKind("/tmp/openlab-a.wav")), index: 3)
        ])
        let open = try rowMenuItem(h, ModelID(id), [loc("cuelist.menu.openExternal")])
        XCTAssertTrue(open.isEnabled)
        await choose(open)
        XCTAssertEqual(opened.map(\.path), ["/tmp/openlab-a.wav"])
        XCTAssertFalse(try rowMenuItem(h, H.group, [loc("cuelist.menu.openExternal")]).isEnabled, "a group has no file")
    }

    /// A cue whose file is missing: the row menu opens the same file search as Tools > Find Missing Files;
    /// a cue whose file is found does not offer it, and Show Mode greys it.
    func testRowMenuFindsAMissingFilesWithTheSameSearchAsTheToolsMenu() async throws {
        let (h, editor, _) = try await harness()
        h.vc.editor = editor
        var searches = 0
        h.vc.onFindMissingFiles = { searches += 1 }
        let id = "00000000-0000-0000-0000-0000000000c2"
        try h.change(upserts: [
            try H.upsertJSON(h.cue(id, "Gone", kind: TestSnapshots.audioKind("/tmp/openlab-gone.wav")), index: 3)
        ])
        let title = loc("cuelist.menu.findFile")
        XCTAssertFalse(try rowMenuItem(h, ModelID(id), [title]).isEnabled, "the file is not known to be missing yet")
        try h.runtime(
            #"{"type":"problems","cue":"\#(id)","problems":[{"type":"media_missing","media":"/tmp/openlab-gone.wav"}]}"#
        )
        let find = try rowMenuItem(h, ModelID(id), [title])
        XCTAssertTrue(find.isEnabled)
        await choose(find)
        XCTAssertEqual(searches, 1)
        h.vc.isEditLocked = true  // as the window sets it
        XCTAssertFalse(try rowMenuItem(h, ModelID(id), [title]).isEnabled)
        h.vc.isEditLocked = false
        XCTAssertFalse(
            try rowMenuItem(h, ModelID(id), [loc("cuelist.menu.revealTarget")]).isEnabled,
            "a missing file cannot be shown in Finder")
        XCTAssertFalse(
            try rowMenuItem(h, ModelID(id), [loc("cuelist.menu.openExternal")]).isEnabled,
            "nor opened in its app")
    }
}
