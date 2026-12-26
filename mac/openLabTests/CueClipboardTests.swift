// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

/// Finder drops, copy / cut / paste and Delete Numbers on the real engine: what the engine
/// made of each, what is refused and that Show Mode blocks every path.
@MainActor
final class CueClipboardTests: XCTestCase {
    typealias H = CueListHarness

    private func harness(_ show: String = "Demo") async throws -> (H, CueEditor, CueEditingTests.SendLog) {
        let (h, editor, log) = try await CueEditingTests.harness(show)
        editor.pasteboard = NSPasteboard.withUniqueName()
        return (h, editor, log)
    }

    // MARK: Finder drops

    func testDropOfFilesIsOneTransactionOfAddsInDropOrderAtThePosition() async throws {
        let (h, editor, log) = try await harness()
        let files = try tempFiles(["b thunder.wav", "a rain.MP3"])
        let before = h.vc.roots.count
        let ids = await editor.addFiles(files, parent: nil, index: 1)
        XCTAssertEqual(ids.count, 2)
        XCTAssertTrue(log.notices.isEmpty)
        await assertEventually { h.vc.roots.count == before + 2 }
        XCTAssertEqual(h.vc.roots[1].id, ids[0])
        XCTAssertEqual(h.vc.roots[2].id, ids[1])
        for (id, file) in zip(ids, files) {
            let cue = try XCTUnwrap(h.vc.node(id)?.cue)
            XCTAssertEqual(cue.kindType, "audio")
            XCTAssertEqual(cue.name, "", "named after its file")
            XCTAssertEqual(cue.raw["kind"]?["media"]?.stringValue, file.standardizedFileURL.path)
            XCTAssertNotNil(cue.number, "numbered by the engine")
        }
        // One transaction: one undo takes both away.
        await editor.undo()
        await assertEventually { h.vc.roots.count == before }
    }

    func testNonAudioAndFolderDropsAreRefusedWhole() async throws {
        let (h, editor, log) = try await harness()
        let before = h.vc.roots.count
        let files = try tempFiles(["a.wav", "notes.txt"], directories: ["folder.wav", "folder"])
        for bad in [[files[1]], [files[2]], [files[3]], [files[0], files[1]], []] {
            let ids = await editor.addFiles(bad, parent: nil, index: 0)
            XCTAssertTrue(ids.isEmpty)
        }
        XCTAssertEqual(log.sent, 0)
        XCTAssertEqual(log.notices.count, 5)
        XCTAssertEqual(log.notices.first, loc("edit.error.dropNotMedia"))
        XCTAssertEqual(h.vc.roots.count, before)
    }

    /// The disk is not asked anything while files are dragged (a share that has stopped answering would hold
    /// GO at each move of the mouse): the name decides. At the drop folders are looked for away from the main
    /// thread and read; a disk that does not answer in time does not lose the drop.
    func testAFolderNamedLikeASoundIsReadAtTheDropAndADeadDiskDoesNotHoldIt() async throws {
        let (h, editor, log) = try await harness()
        let files = try tempFiles(["a.wav"], directories: ["Stems.wav"])
        // As a drag names a folder it has not looked at: no slash at the end.
        let folder = try XCTUnwrap(URL(string: files[1].absoluteString.trimmingCharacters(in: ["/"])))
        XCTAssertEqual(
            h.vc.fileDropPlan([files[0], folder], item: nil, index: 0), .insert([files[0], folder], nil, 0),
            "nothing on the disk is looked at during the drag")
        try FileManager.default.copyItem(at: files[0], to: files[1].appendingPathComponent("stem.wav"))
        let ids = await editor.addFiles([files[0], folder], parent: nil, index: 0)
        XCTAssertEqual(ids.count, 2, "the sound, and the one in the folder")
        XCTAssertEqual(log.notices, [])

        let waits = ManualScheduler()
        editor.dropReader.scheduler = waits
        editor.dropReader.run = { _ in }  // the disk never answers
        let drop = Task { await editor.addFiles([files[0]], parent: nil, index: 0) }
        await assertEventually { await waits.waitingCount == 1 }
        await waits.fire()
        let kept = await drop.value
        XCTAssertEqual(kept.count, 1)

        // A folder, which a sleeping disk takes a while to read: said after a moment, then given up.
        let before = h.vc.roots.count
        let late = Task { await editor.addFiles([files[0], files[1]], parent: nil, index: 0) }
        await assertEventually { await waits.waitingCount == 1 }
        await waits.fire()
        await assertEventually { log.notices == [loc("edit.drop.reading")] }
        await assertEventually { await waits.waitingCount == 1 }
        await waits.fire()
        let named = await late.value
        XCTAssertEqual(named.count, 1, "the loose file")
        XCTAssertEqual(log.notices.last, loc("edit.drop.unanswered"))
        await assertEventually { h.vc.roots.count == before + 1 }
    }

    func testFileDropPlan() async throws {
        let h = try await H(collapsed: false)
        let wav = try tempFiles(["a.wav", "b.flac"])
        let on = NSOutlineViewDropOnItemIndex
        let door = h.vc.node(H.door)
        // One file on an audio cue replaces its file.
        XCTAssertEqual(h.vc.fileDropPlan([wav[0]], item: door, index: on), .replace(H.door, wav[0]))
        // Two files on it make cues after it; on a group they go to its end; between rows where they fall.
        XCTAssertEqual(h.vc.fileDropPlan(wav, item: door, index: on), .insert(wav, H.group, 1))
        XCTAssertEqual(h.vc.fileDropPlan(wav, item: h.vc.node(H.group), index: on), .insert(wav, H.group, 3))
        XCTAssertEqual(h.vc.fileDropPlan(wav, item: nil, index: 0), .insert(wav, nil, 0))
        XCTAssertNil(h.vc.fileDropPlan(try tempFiles(["x.txt"]), item: nil, index: 0))
        h.vc.isEditLocked = true
        XCTAssertNil(h.vc.fileDropPlan(wav, item: nil, index: 0), "Show Mode")
    }

    func testMixedDropKeepsTheAudioFilesAndReportsTheRest() async throws {
        let (h, editor, log) = try await harness()
        let files = try tempFiles(["a.wav", "notes.txt", "b.flac"])
        let plan = try XCTUnwrap(h.vc.fileDropPlan(files, item: nil, index: 0))
        XCTAssertEqual(plan, .insert([files[0], files[2]], nil, 0))
        XCTAssertEqual(CueListViewController.skipped(files, plan), 1)
        // A folder comes along, to be read once dropped.
        let mixed = try tempFiles(["c.wav"], directories: ["Stems.wav"])
        let folderPlan = try XCTUnwrap(h.vc.fileDropPlan(mixed, item: nil, index: 0))
        XCTAssertEqual(folderPlan, .insert(mixed, nil, 0))
        XCTAssertEqual(CueListViewController.skipped(mixed, folderPlan), 0)
        XCTAssertEqual(
            String(format: loc("edit.drop.skipped.one"), 1),
            "1 dropped file was not a sound, movie or image and was left out.")
        let ids = await editor.addFiles([files[0], files[2]], parent: nil, index: 0, skipped: 1)
        XCTAssertEqual(ids.count, 2)
        XCTAssertEqual(log.notices, [String(format: loc("edit.drop.skipped.one"), 1)])
        await assertEventually { h.vc.roots.prefix(2).map(\.id) == ids }
    }

    func testChooseButtonReplacesTheFileThroughTheDropPath() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        wc.cueList.view.frame = NSRect(x: 0, y: 0, width: 800, height: 400)
        let wav = try tempFiles(["chosen.wav"])[0]
        wc.pickFile = { _ in wav }
        // The door cue is idle (a running cue refuses a new file).
        let audio = try XCTUnwrap(wc.cueList.node(H.door)?.id)
        wc.cueList.selectAsUser([audio])
        await assertEventually { wc.inspector.chooseButton.isEnabled }
        wc.inspector.chooseButton.performClick(nil)
        await assertEventually {
            rig.store.model?.cue(H.door)?.raw["kind"]?["media"]?.stringValue == wav.standardizedFileURL.path
        }
        // A cancelled panel sends nothing; Show Mode disables the button.
        let log = CueEditingTests.SendLog(rig)
        wc.pickFile = { _ in nil }
        wc.inspector.chooseButton.performClick(nil)
        for _ in 0..<50 { await Task.yield() }
        XCTAssertEqual(log.sent, 0)
        wc.setShowMode(true)
        XCTAssertFalse(wc.inspector.chooseButton.isEnabled)
    }

    func testFooterGearCallsOnSettings() {
        let footer = FooterBar()
        var opened = 0
        footer.onSettings = { opened += 1 }
        XCTAssertTrue(footer.settingsButton.isEnabled)
        footer.settingsButton.performClick(nil)
        XCTAssertEqual(opened, 1)
    }

    func testReplaceFileSendsTheMediaAloneAndSkipsBusyCues() async throws {
        let (h, editor, log) = try await harness()
        let wav = try tempFiles(["new.wav"])[0]
        // A level set first: the file alone is replaced, so it stays.
        var levels = try XCTUnwrap(h.store.model?.cue(H.door)?.raw["kind"]?["levels"])
        levels.set("master_db", .double(-7))
        _ = await h.store.send(command: .setProperty(H.door, .kindFields(["levels": levels])))
        let before = try XCTUnwrap(h.store.model?.cue(H.door)?.raw["kind"])
        await editor.replaceFile(of: H.door, with: wav)
        await assertEventually {
            h.store.model?.cue(H.door)?.raw["kind"]?["media"]?.stringValue == wav.standardizedFileURL.path
        }
        var after = try XCTUnwrap(h.store.model?.cue(H.door)?.raw["kind"])
        after.set("media", before["media"] ?? .null)
        XCTAssertEqual(after, before, "levels, routing and slices are the engine's, not this copy of them")
        // A playing cue keeps its file.
        try await CueEditingTests.start(h, H.rain)
        log.reset()
        await editor.replaceFile(of: H.rain, with: wav)
        XCTAssertEqual(log.sent, 0)
        XCTAssertEqual(log.notices, [loc("edit.error.replaceBusy")])
    }

    /// Both encodings are the engine's golden fixtures (engine/fixtures/protocol/client).
    func testMediaAndPasteClipboardEncodeAsTheGoldenFixtures() throws {
        let media = try Fixtures.json("client", "command_set_cue_media")["command"]
        XCTAssertEqual(
            Command.setProperty("00000000-0000-0000-0000-00000000000c", .media("/Volumes/Show/thunder.wav")).json, media
        )
        let paste = try XCTUnwrap(Fixtures.json("client", "command_paste_clipboard")["command"])
        XCTAssertEqual(
            Command.pasteClipboard(
                at: Command.position(
                    list: "00000000-0000-0000-0000-000000000001", parent: "00000000-0000-0000-0000-00000000000a",
                    index: 2),
                cues: try XCTUnwrap(paste["cues"]?.arrayValue)
            ).json, paste)
        let fromFolder = try XCTUnwrap(Fixtures.json("client", "command_paste_clipboard_from_folder")["command"])
        XCTAssertEqual(
            Command.pasteClipboard(
                at: Command.position(
                    list: "00000000-0000-0000-0000-000000000001", parent: "00000000-0000-0000-0000-00000000000a",
                    index: 2),
                cues: try XCTUnwrap(fromFolder["cues"]?.arrayValue), sourceDir: "/Volumes/Show A"
            ).json, fromFolder)
        XCTAssertEqual(
            CueProperty.media(nil).json, .object(["type": .string("media"), "value": .null]), "null clears the file")
    }

    // MARK: Copy, cut, paste

    private func put(_ editor: CueEditor, _ json: String) {
        editor.pasteboard.clearContents()
        editor.pasteboard.setString(json, forType: CueEditor.pasteType)
    }

    /// The pasteboard says which folder the cues' relative paths are in; pasted into a show elsewhere
    /// the engine reads them against it, so the copy plays the same file.
    func testPasteSendsTheFolderOfTheShowTheCuesWereCopiedFromAndNoneForAnUntitledShow() async throws {
        let (h, editor, _) = try await harness()
        let folder = try XCTUnwrap(h.store.document?.path.map { ($0 as NSString).deletingLastPathComponent })
        XCTAssertEqual(h.vc.node(H.door)?.cue.raw["kind"]?["media"]?.stringValue, "media/d.wav", "relative")
        h.vc.select([H.door])
        _ = await editor.copySelection()
        let text = try XCTUnwrap(editor.pasteboard.string(forType: CueEditor.pasteType))
        XCTAssertEqual(CueEditor.clipboardSourceDir(text), folder.precomposedStringWithCanonicalMapping)
        // Into an untitled show (no folder of its own): the copy names the file absolutely.
        let untitled = try await Rig.open(nil)
        guard case .success(let ok) = await untitled.client.send({ .request(id: $0, .new) }),
            case .opened(let doc)? = ok.data
        else { return XCTFail("new") }
        let other = try await H(collapsed: false, rig: try await Self.bound(untitled, doc))
        let editor2 = CueEditor(store: other.store, cueList: other.vc)
        editor2.pasteboard = editor.pasteboard
        await editor2.paste()
        await assertEventually { other.vc.roots.count == 1 }
        XCTAssertEqual(
            other.vc.roots.first?.cue.raw["kind"]?["media"]?.stringValue,
            (folder as NSString).appendingPathComponent("media/d.wav"))
        // Copied from that untitled show, the pasteboard names no folder.
        other.vc.select([try XCTUnwrap(other.vc.roots.first?.id)])
        _ = await editor2.copySelection()
        XCTAssertNil(
            CueEditor.clipboardSourceDir(try XCTUnwrap(editor2.pasteboard.string(forType: CueEditor.pasteType))))
        _ = await untitled.client.send({ .close(id: $0, doc: doc, discardChanges: true) })
    }

    /// A rig bound to `doc` on `app`'s engine (a show the test made with `new`).
    private static func bound(_ app: Rig, _ doc: ModelID) async throws -> Rig {
        let rig = Rig(engine: app.testEngine, workspace: doc)
        guard await rig.connect() else { throw TestEngineError.notConnected }
        return rig
    }

    func testCopyThenPasteSendsOneRawPasteAfterTheSelectionAndSelectsTheCopy() async throws {
        let (h, editor, log) = try await harness()
        h.vc.select([H.door])
        let copied = await editor.copySelection()
        XCTAssertTrue(copied)
        XCTAssertEqual(log.sent, 0, "copy changes nothing")
        h.vc.select([H.rain])
        await editor.paste()
        await assertEventually { h.vc.node(H.group)?.children.count == 4 }
        await assertEventually { h.vc.selectedIDs().count == 1 }
        let copy = try XCTUnwrap(h.vc.selectedIDs().first)
        XCTAssertNotEqual(copy, H.door, "the copy the engine made is selected")
        let cue = try XCTUnwrap(h.vc.node(copy)?.cue)
        XCTAssertEqual(cue.name, "Door slam")
        XCTAssertEqual(cue.raw["kind"]?["media"]?.stringValue, "media/d.wav")
        XCTAssertNotEqual(cue.number, "2.1", "the engine gave it a number of its own")
        XCTAssertEqual(h.vc.node(H.group)?.children.map(\.id), [H.door, H.rain, copy, H.radio])
    }

    func testGroupWithChildrenPastesAsOneRawCueAndTheWholeCopyIsThere() async throws {
        let (h, editor, _) = try await harness()
        h.vc.select([H.group, H.door])
        await editor.copySelection()
        await editor.paste()
        await assertEventually { h.vc.selectedIDs().count == 1 }
        let copy = try XCTUnwrap(h.vc.selectedIDs().first)
        XCTAssertNotEqual(copy, H.group)
        XCTAssertEqual(
            h.vc.node(copy)?.children.map(\.cue.name), ["Door slam", "Rain", "Radio"],
            "the selected child is part of the group, not pasted again")
    }

    func testSeveralCopiedCuesPasteInOnePasteCommandAndAllAreSelected() async throws {
        let (h, editor, _) = try await harness()
        h.vc.select([H.intro, H.fade])
        await editor.copySelection()
        h.vc.select([H.intro])
        await editor.paste()
        await assertEventually { h.vc.selectedIDs().count == 2 }
        let copies = h.vc.selectedIDs()
        XCTAssertFalse(Set(copies).contains(H.intro))
        XCTAssertFalse(Set(copies).contains(H.fade))
        XCTAssertEqual(h.vc.roots.map(\.id), [H.intro] + copies + [H.fade, H.group])
        // One paste: one undo takes both copies away.
        await editor.undo()
        await assertEventually { h.vc.roots.map(\.id) == [H.intro, H.fade, H.group] }
    }

    /// The clipboard is what crosses workspaces; what the destination lacks is the engine's to repair
    /// (engine/crates/core/tests/command_prepare.rs, engine/crates/engine/tests/control_media_paths.rs).
    func testPasteIntoASecondWorkspaceSendsTheClipboardThere() async throws {
        let (h, editor, log) = try await harness()
        let (other, editor2, _) = try await harness("Second")
        editor2.pasteboard = editor.pasteboard  // the pasteboard is what crosses
        h.vc.select([H.door])
        await editor.copySelection()
        await editor2.paste()
        await assertEventually { other.vc.roots.count == 1 }
        XCTAssertEqual(other.vc.roots.first?.cue.name, "Door slam")
        XCTAssertEqual(log.sent, 0, "the first workspace is left alone")
        // A clipboard from a workspace with other cues, patches and numbers goes as it is: the engine
        // repairs what this one lacks (the patch, the target).
        let foreignPatch = try XCTUnwrap(
            JSONDecoder().decode(
                ModelObject.self,
                from: Data(#"{"id":"00000000-0000-0000-0000-0000000000fe","outputs":[{},{}]}"#.utf8)))
        var a = try XCTUnwrap(NewCueKind.audio.cueJSON(id: "00000000-0000-0000-0000-0000000000f1", patch: foreignPatch))
        a.set("number", .string("1"))
        a.set("name", .string("A"))
        var b = try XCTUnwrap(NewCueKind.stop.cueJSON(id: "00000000-0000-0000-0000-0000000000f2", patch: nil))
        b.set("number", .string("9"))
        b.set("name", .string("B"))
        var kind = try XCTUnwrap(b["kind"])
        kind.set("target", .string("00000000-0000-0000-0000-0000000000ff"))
        b.set("kind", kind)
        put(editor2, try JSONValue.object(["version": .int(1), "cues": .array([a, b])]).text())
        await editor2.paste()
        await assertEventually { other.vc.roots.count == 3 }
        XCTAssertEqual(Set(other.vc.roots.map(\.cue.name)), ["Door slam", "A", "B"])
        // The engine gave A this workspace's patch.
        let pasted = try XCTUnwrap(other.vc.roots.first { $0.cue.name == "A" })
        XCTAssertEqual(pasted.cue.raw["kind"]?["patch"]?.stringValue, other.store.model?.patches.first?.id.raw)
    }

    func testPasteWithNothingValidOnThePasteboardDoesNothing() async throws {
        let (h, editor, log) = try await harness()
        h.vc.select([H.intro])
        await editor.paste()
        var memo = try XCTUnwrap(NewCueKind.memo.cueJSON(id: "00000000-0000-0000-0000-0000000000f3", patch: nil))
        memo.set("name", .string("Pasted"))
        let cue = try memo.text()
        let bad = [
            "not json", "[]", #"{"version":2,"cues":[\#(cue)]}"#, #"{"cues":[\#(cue)]}"#, #"{"version":1,"cues":{}}"#,
            #"{"version":1,"cues":[]}"#, #"{"version":1,"cues":[5]}"#,
            #"{"version":1,"cues":[{"kind":{"type":"memo"}}]}"#,
            #"{"version":1,"cues":[{"id":3,"kind":{"type":"memo"}}]}"#, #"{"version":1,"cues":[{"id":"x"}]}"#,
            #"{"version":1,"cues":[{"id":"g","kind":{"type":"group","children":[{"id":"y"}]}}]}"#,
        ]
        for text in bad {
            put(editor, text)
            await editor.paste()
        }
        XCTAssertEqual(log.sent, 0)
        XCTAssertEqual(h.vc.roots.count, 3)
        put(editor, #"{"version":1,"cues":[\#(cue)]}"#)
        await editor.paste()
        await assertEventually("the good payload still pastes") { h.vc.roots.map(\.cue.name).contains("Pasted") }
    }

    func testCutCopiesThenDeletesAndStopsARunningCue() async throws {
        let (h, editor, log) = try await harness()
        try await CueEditingTests.start(h, H.rain)
        log.reset()
        h.vc.select([H.rain])
        await editor.cutSelection()
        XCTAssertTrue(log.notices.isEmpty, "no alert: \(log.notices)")
        XCTAssertNotNil(editor.pasteboard.string(forType: CueEditor.pasteType))
        await assertEventually { h.vc.node(H.rain) == nil }
        try await h.rig.advance(0.05)
        await assertEventually { !h.store.cueStates.values.contains { $0.state.isActive } }
        await editor.undo()
        await assertEventually { h.vc.node(H.rain) != nil }
        XCTAssertFalse(h.store.cueStates.values.contains { $0.state.isActive }, "back idle")
        h.vc.select([H.door])
        await editor.cutSelection()
        XCTAssertNotNil(editor.pasteboard.string(forType: CueEditor.pasteType))
        await assertEventually { h.vc.node(H.door) == nil }
        h.vc.select([H.intro])
        await editor.paste()
        await assertEventually { h.vc.roots.map(\.cue.name).contains("Door slam") }
    }

    /// An editor whose cue list is released before this returns (its window is gone).
    private func orphanEditor(_ store: WorkspaceStore) -> CueEditor {
        CueEditor(store: store, cueList: CueListViewController(store: store))
    }

    /// The editor must not trap when its window is gone while an edit is queued (it held the cue list unowned).
    func testEditsAfterTheCueListIsGoneDoNothing() async throws {
        let rig = try await Rig.open()
        let editor = orphanEditor(rig.store)
        let log = CueEditingTests.SendLog(rig)
        editor.pasteboard = NSPasteboard.withUniqueName()
        XCTAssertNil(editor.cueList, "the test must really release the cue list")
        let wav = try tempFiles(["a.wav"])[0]
        await editor.replaceFile(of: H.door, with: wav)
        _ = await editor.addFiles([wav], parent: nil, index: 0)
        await editor.paste()
        await editor.deleteSelection()
        await editor.deleteNumbers()
        _ = await editor.copySelection()
        await editor.move([H.door], to: nil, at: 0)
        XCTAssertEqual(log.sent, 0)
    }

    // MARK: Delete numbers

    /// Cut then Paste moves a cue and it keeps its timecode trigger; the same Cut pasted again, a Copy pasted, and a
    /// Paste after the Cut was undone make copies whose trigger is off.
    func testPasteOfACutKeepsTheTimecodeTriggerAndEveryOtherPasteTurnsItOff() async throws {
        let (h, editor, _) = try await harness()
        let name = try XCTUnwrap(h.vc.node(H.fade)?.cue.name)
        var triggers = try XCTUnwrap(h.vc.node(H.fade)?.cue.raw["triggers"])
        let on: JSONValue = .object([
            "enabled": .bool(true), "format": .string("real_time"), "hours": .int(1), "minutes": .int(2),
            "seconds": .int(3), "fraction": .int(4),
        ])
        triggers.set("timecode", on)
        let set = await h.store.send(
            command: Command(
                .object([
                    "type": .string("set_cue_property"), "id": .string(H.fade.raw),
                    "property": .object(["type": .string("triggers"), "value": triggers]),
                ])))
        guard case .success = set else { return XCTFail("the trigger was not set: \(set)") }
        func timecodes() -> [Bool] {
            h.vc.roots.filter { $0.cue.name == name }.map {
                if case .bool(true)? = $0.cue.raw["triggers"]?["timecode"]?["enabled"] { return true }
                return false
            }
        }
        await assertEventually { timecodes() == [true] }
        // Cut, Undo, Paste: the cue is back, so the paste is a copy.
        h.vc.select([H.fade])
        await editor.cutSelection()
        await assertEventually { h.vc.node(H.fade) == nil }
        await editor.undo()
        await assertEventually { h.vc.node(H.fade) != nil }
        h.vc.select([H.intro])
        await editor.paste()
        await assertEventually { timecodes().count == 2 && timecodes().filter { $0 }.count == 1 }
        // Cut both, Paste: one moves back with its trigger; the next Paste is a copy.
        h.vc.select(h.vc.roots.filter { $0.cue.name == name }.map(\.cue.id))
        await editor.cutSelection()
        await assertEventually { timecodes().isEmpty }
        h.vc.select([H.intro])
        await editor.paste()
        await assertEventually { timecodes().count == 2 && timecodes().filter { $0 }.count == 1 }
        await editor.paste()
        await assertEventually { timecodes().count == 4 && timecodes().filter { $0 }.count == 1 }
        h.vc.select(h.vc.roots.filter { $0.cue.name == name }.map(\.cue.id))
        _ = await editor.copySelection()
        await editor.paste()
        await assertEventually { timecodes().filter { $0 }.count == 1 && timecodes().count == 8 }
    }

    func testDeleteNumbersClearsTheSelectedCuesNumbers() async throws {
        let (h, editor, log) = try await harness()
        h.vc.select([H.door, H.radio])
        await editor.deleteNumbers()
        await assertEventually { h.vc.node(H.door)?.cue.number == nil && h.vc.node(H.radio)?.cue.number == nil }
        XCTAssertEqual(h.vc.node(H.rain)?.cue.number, "2.2", "only the selected cues")
        // Nothing left to clear: nothing is sent.
        log.reset()
        await editor.deleteNumbers()
        XCTAssertEqual(log.sent, 0)
    }

    func testCmdDInTheCuesMenu() {
        let menus = MainMenu.make()
        let item = menus.bar.items.compactMap(\.submenu).flatMap(\.items).first {
            $0.action == #selector(AppDelegate.deleteNumbers(_:))
        }
        XCTAssertEqual(item?.keyEquivalent, "d")
        XCTAssertEqual(item?.keyEquivalentModifierMask, [.command])
    }

    // MARK: Show Mode

    func testShowModeBlocksEveryPath() async throws {
        let rig = try await Rig.open()
        let wc = WorkspaceWindowController(store: rig.store)
        wc.cueList.view.frame = NSRect(x: 0, y: 0, width: 800, height: 400)
        let first = try XCTUnwrap(wc.cueList.roots.first?.id)
        let e = wc.editor
        e.pasteboard = NSPasteboard.withUniqueName()
        wc.cueList.select([first])
        let files = try tempFiles(["a.wav"])
        wc.setShowMode(true)
        await assertEventually { rig.store.document?.showMode == true }
        let log = CueEditingTests.SendLog(rig)
        let revision = rig.store.revision
        let payload = "{\"cues\":[{\"id\":\"x\"}]}"
        e.pasteboard.setString(payload, forType: CueEditor.pasteType)
        let copied = await e.copySelection()
        XCTAssertFalse(copied)
        await e.cutSelection()
        await e.paste()
        await e.deleteNumbers()
        // The cue row menu's actions reach the same editor.
        wc.cueList.rowCut(nil)
        wc.cueList.rowPaste(nil)
        wc.cueList.rowDelete(nil)
        wc.cueList.rowCopy(nil)
        await e.addFiles(files, parent: nil, index: 0)
        await e.replaceFile(of: first, with: files[0])
        XCTAssertNil(wc.cueList.fileDropPlan(files, item: nil, index: 0))
        for _ in 0..<50 { await Task.yield() }
        XCTAssertEqual(log.sent, 0, "nothing reached the engine")
        await rig.sync()
        XCTAssertEqual(rig.store.revision, revision, "and the engine changed nothing")
        XCTAssertEqual(e.pasteboard.string(forType: CueEditor.pasteType), payload, "copy did not run")
    }
}

extension XCTestCase {
    /// Real WAV files (one second of silence), so the engine probes them as playable audio.
    func tempFiles(_ names: [String], directories: [String] = []) throws -> [URL] {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        for d in directories {
            try FileManager.default.createDirectory(
                at: dir.appendingPathComponent(d), withIntermediateDirectories: true)
        }
        let demo = try XCTUnwrap(
            Bundle(for: CueEditingTests.self).url(forResource: "TestShows", withExtension: nil)?
                .appendingPathComponent("Demo/media/a.wav"))
        let wav = try Data(contentsOf: demo)
        for n in names { try (n.hasSuffix(".wav") ? wav : Data()).write(to: dir.appendingPathComponent(n)) }
        return (names + directories).map { dir.appendingPathComponent($0) }
    }
}

/// Folders dropped from Finder, on the whole app and the real engine: each test is one flow, the drop made as
/// AppKit makes it, and what the list and the footer then show.
@MainActor
final class FolderDropTests: ListWindowHarness {
    /// A folder holding `files` (a `.wav` plays), each folder on the way made.
    private func folder(_ name: String, _ files: [String]) throws -> URL {
        let folder = real.folder.appendingPathComponent("\(UUID().uuidString)/\(name)", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        for (n, file) in files.enumerated() {
            let url = folder.appendingPathComponent(file)
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            if file.hasSuffix(".wav") {
                try writeWAV(url, seconds: 0.5 + Double(n) / 10)
            } else {
                try Data("not a sound".utf8).write(to: url)
            }
        }
        return folder
    }

    /// Drops `urls` as a drag from Finder let go there; false when the list refuses it.
    @discardableResult
    private func drop(_ urls: [URL], in parent: ModelID? = nil, at index: Int, point: NSPoint = .zero) -> Bool {
        let view = wc.cueList
        let info = ToolbarDrag(files: urls, at: point)
        let item = parent.flatMap { view.node($0) }
        let shown = view.outlineView(
            view.outlineView, validateDrop: info, proposedItem: item, proposedChildIndex: index)
        guard shown != [] else { return false }
        return view.outlineView(view.outlineView, acceptDrop: info, item: item, childIndex: index)
    }

    private func names(_ cues: [Cue]) -> [String] {
        cues.map { (($0.raw["kind"]?["media"]?.stringValue ?? $0.name) as NSString).lastPathComponent }
    }
    private var top: [Cue] { store.model?.cueLists.first { $0.id == list }?.cues ?? [] }
    private var said: String { wc.footer.noticeLabel.stringValue }

    /// The names of the selected rows, as they are drawn.
    private func selectedRows() -> [String] {
        let view = wc.cueList
        return view.outlineView.selectedRowIndexes.compactMap { row in
            (view.outlineView.item(atRow: row) as? CueNode).flatMap { try? nameText(view, $0.id) }
        }
    }

    /// The look at the disk held until `release`, as a drive that does not answer holds it.
    private final class HeldDisk {
        private var work: [@Sendable () -> Void] = []
        var isAsked: Bool { !work.isEmpty }
        func hold(_ one: @escaping @Sendable () -> Void) { work.append(one) }
        func release() {
            for one in work { DispatchQueue.global().async(execute: one) }
            work = []
        }
    }

    private func holdDisk() -> HeldDisk {
        let held = HeldDisk()
        wc.editor.dropReader.scheduler = ManualScheduler()
        wc.editor.dropReader.run = { held.hold($0) }
        return held
    }

    func testAFolderDroppedBetweenTwoCuesMakesACueOfEachFileThatPlays() async throws {
        let before = top.map(\.id)
        let sounds = try folder("Sounds", ["10 rain.wav", "2 door.wav", "1 wind.wav", "poster.png", "notes.txt"])
        XCTAssertTrue(drop([sounds], at: 1))
        let made = ["1 wind.wav", "2 door.wav", "10 rain.wav", "poster.png"]
        await assertEventually { self.top.count == before.count + 4 }
        XCTAssertEqual(names(Array(top[1...4])), made)
        XCTAssertEqual([top[0].id] + top.dropFirst(5).map(\.id), before, "between the two cues")
        await assertEventually { self.selectedRows() == made }
        await assertEventually { self.said == String(format: loc("edit.drop.skipped.one"), 1) }
        XCTAssertNil(wc.window?.attachedSheet, "nothing comes up over the list")
    }

    func testOneUndoTakesADroppedFoldersCuesAwayAndOneRedoBringsThemBack() async throws {
        let before = top.map(\.id)
        drop([try folder("Sounds", ["a.wav", "b.wav", "c.wav"])], at: 1)
        await assertEventually { self.top.count == before.count + 3 }
        let with = top.map(\.id)
        await wc.editor.undo()
        await assertEventually { self.top.map(\.id) == before }
        await wc.editor.redo()
        await assertEventually { self.top.map(\.id) == with }
    }

    func testAFolderAndLooseFilesDroppedTogetherAreOneSortedRun() async throws {
        let before = top.count
        let loose = try folder("Loose", ["wind.wav", "applause.wav"])
        let bells = try folder("Bells", ["2.wav", "10.wav"])
        drop([loose.appendingPathComponent("wind.wav"), bells, loose.appendingPathComponent("applause.wav")], at: 1)
        await assertEventually { self.top.count == before + 4 }
        XCTAssertEqual(names(Array(top[1...4])), ["applause.wav", "2.wav", "10.wav", "wind.wav"])
    }

    func testTheFilesOfFoldersInADroppedFolderComeTooAndLinksPackagesAndHiddenFilesDoNot() async throws {
        let before = top.count
        let show = try folder(
            "Show",
            ["Act 2/a.wav", "Act 10/b.wav", "Act 2/Rain/c.wav", ".d.wav", "Player.app/Contents/e.wav", "z.wav"])
        let files = FileManager.default
        let link = { (name: String, to: String) in
            try files.createSymbolicLink(
                at: show.appendingPathComponent(name), withDestinationURL: show.appendingPathComponent(to))
        }
        try link("linked", "Act 2")
        try link("link.wav", "z.wav")
        let alias = try show.appendingPathComponent("z.wav").bookmarkData(options: .suitableForBookmarkFile)
        try URL.writeBookmarkData(alias, to: show.appendingPathComponent("alias.wav"))
        drop([show], at: 1)
        await assertEventually { self.top.count == before + 4 }
        XCTAssertEqual(names(Array(top[1...4])), ["a.wav", "c.wav", "b.wav", "z.wav"])
        // Two symbolic links, an alias and a package.
        await assertEventually { self.said == String(format: loc("edit.drop.skipped"), 4) }
    }

    func testADroppedFolderWithNothingPlayableMakesNoCueAndSaysSo() async throws {
        let before = top.count
        for files in [[], ["notes.txt"]] {
            wc.footer.showNotice("", error: false)
            XCTAssertTrue(drop([try folder("Papers", files)], at: 1))
            await assertEventually { self.said == loc("edit.drop.emptyFolder") }
            XCTAssertEqual(top.count, before)
            XCTAssertNil(wc.window?.attachedSheet)
        }
    }

    func testAFolderDroppedIntoAGroupAndOnACartIsAsLooseFilesThere() async throws {
        let sounds = try folder("Sounds", ["b.wav", "a.wav"])
        let kids = { self.store.model?.cue(self.group)?.children ?? [] }
        let before = kids().count
        drop([sounds], in: group, at: NSOutlineViewDropOnItemIndex)
        await assertEventually { kids().count == before + 2 }
        XCTAssertEqual(names(Array(kids().suffix(2))), ["a.wav", "b.wav"])

        wc.sidebar.newCartButton.performClick(nil)
        await assertEventually { self.store.model?.cueLists.contains { $0.isCart } == true }
        let cart = try XCTUnwrap(store.model?.cueLists.first { $0.isCart })
        wc.cueList.showList(cart.id)
        let grid = wc.cueList.cartGrid
        await assertEventually { grid.tiles.count == 16 }
        XCTAssertTrue(grid.drop(.files([sounds]), at: CartPosition(row: 2, column: 2)))
        let onCart = { self.store.model?.cueLists.first { $0.id == cart.id }?.cues ?? [] }
        await assertEventually { onCart().count == 2 }
        XCTAssertEqual(names(onCart()), ["a.wav", "b.wav"])
        XCTAssertEqual(
            onCart().map(\.cartPosition), [CartPosition(row: 2, column: 2), CartPosition(row: 1, column: 1)])
    }

    func testWhileADroppedFolderIsReadTheWindowWorksAGoPlaysAndTheCuesLandInTheirPlace() async throws {
        wc.cueList.selectAsUser([intro])
        await assertEventually { self.store.playheads[self.list] == self.intro }
        let before = top.map(\.id)
        let sounds = try folder("Sounds", ["a.wav", "b.wav"])
        let disk = holdDisk()
        drop([sounds], at: 1)
        await assertEventually { disk.isAsked }
        wc.masthead.goButton.performClick(nil)
        await advanceUntil("the first cue plays, the next stands by") {
            self.store.cueStates[self.intro]?.state == .running && self.store.playheads[self.list] == self.fade
        }
        await assertEventually { self.wc.cueList.selectedIDs() == [self.fade] }
        disk.release()
        await assertEventually { self.top.count == before.count + 2 }
        XCTAssertEqual(names(Array(top[1...2])), ["a.wav", "b.wav"], "where they were dropped")
        XCTAssertEqual(top[3].id, fade)
        try await real.advance(seconds: 0.05)
        XCTAssertEqual(wc.cueList.selectedIDs(), [fade], "what is next stays next")
        XCTAssertEqual(store.playheads[list], fade)

        // Show Mode comes on meanwhile: nothing is made.
        let second = holdDisk()
        drop([sounds], at: 1)
        await assertEventually { second.isAsked }
        await wc.requestShowMode(true)
        await assertEventually { self.wc.isShowMode }
        second.release()
        await read(wc.editor.dropReader)
        XCTAssertEqual(top.count, before.count + 2)
    }

    /// Presses the keys of `text` in `window`, as they reach the app there.
    private func type(_ text: String, in window: NSWindow) throws {
        for c in text {
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                    context: nil, characters: String(c), charactersIgnoringModifiers: String(c), isARepeat: false,
                    keyCode: c == " " ? 49 : 0))
            if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
        }
    }

    /// Drops a folder of two sounds after the first cue, which stands by, and does `begin` while it is read; once
    /// its cues are there, nothing else has changed.
    private func aFolderComes(while begin: () throws -> Void) async throws {
        keyDoc = app.windows.keys.first
        app.isTextEditing = { [unowned self] in (app.keyWindow()?.firstResponder as? NSText)?.isEditable == true }
        wc.cueList.selectAsUser([intro])
        await assertEventually { self.store.engineHeads[self.list] == self.intro }
        let before = top.count
        let sounds = try folder("Sounds", ["a.wav", "b.wav"])
        let disk = holdDisk()
        drop([sounds], at: 1)
        await assertEventually { disk.isAsked }
        try begin()
        let typedIn = app.keyWindow()?.firstResponder
        let name = store.model?.cue(intro)?.name
        disk.release()
        await assertEventually { self.said == String(format: loc("edit.drop.read"), 2) }
        await read(wc.editor.dropReader)
        XCTAssertEqual(top.count, before + 2)
        XCTAssertEqual(wc.cueList.selectedIDs(), [intro], "the selection stays")
        XCTAssertEqual(store.playheads[list], intro, "and the playhead")
        XCTAssertTrue(app.keyWindow()?.firstResponder === typedIn, "and the focus")
        XCTAssertEqual(store.model?.cue(intro)?.name, name, "nothing typed is committed")
    }

    private func assertNothingPlays(line: UInt = #line) async throws {
        for _ in 0..<5 { try await real.advance(seconds: 0.05) }
        XCTAssertFalse(store.cueStates.values.contains { $0.state == .running }, "a typed space was GO", line: line)
    }

    func testAFolderReadWhileACellIsTypedInLeavesTheTypingTheSelectionAndThePlayhead() async throws {
        let window = try XCTUnwrap(wc.window)
        try await aFolderComes {
            XCTAssertTrue(wc.cueList.beginCellEdit(intro, column: "name"))
            try type("Thunder", in: window)
        }
        try type(" roll", in: window)
        try await assertNothingPlays()
        window.makeFirstResponder(wc.cueList.outlineView)
        await assertEventually { self.store.model?.cue(self.intro)?.name == "Thunder roll" }
    }

    func testAFolderReadWhileTheInspectorIsTypedInLeavesTheTypingTheSelectionAndThePlayhead() async throws {
        let window = try XCTUnwrap(wc.window)
        try await aFolderComes {
            XCTAssertTrue(window.makeFirstResponder(wc.inspector.nameField))
            try type("Thunder", in: window)
        }
        try type(" roll", in: window)
        try await assertNothingPlays()
        window.makeFirstResponder(wc.cueList.outlineView)
        await assertEventually { self.store.model?.cue(self.intro)?.name == "Thunder roll" }
    }

    func testAFolderReadWhileAnotherWindowIsTypedInOrAMenuIsOpenLeavesTheSelectionAndThePlayhead() async throws {
        let other = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 60), styleMask: .titled, backing: .buffered,
            defer: true)
        other.isReleasedWhenClosed = false
        let field = NSTextField(frame: NSRect(x: 10, y: 10, width: 100, height: 22))
        other.contentView?.addSubview(field)
        try await aFolderComes {
            keyWindowOverride = other
            XCTAssertTrue(other.makeFirstResponder(field))
        }
        keyWindowOverride = nil
        await wc.editor.undo()

        wc.footer.showNotice("", error: false)
        try await aFolderComes {
            NotificationCenter.default.post(name: NSMenu.didBeginTrackingNotification, object: NSMenu())
        }
        NotificationCenter.default.post(name: NSMenu.didEndTrackingNotification, object: NSMenu())
    }

    /// The look for a folder at a file dropped on a cue takes as long: what is typed meanwhile is not ended,
    /// and a refusal is said in the footer, not by a sheet that takes the keys.
    func testAFileDroppedOnACueWhileACellIsTypedInLeavesTheTyping() async throws {
        keyDoc = app.windows.keys.first
        let window = try XCTUnwrap(wc.window)
        let sounds = try folder("Sounds", ["a.wav", "poster.png"])
        for (file, refused) in [("poster.png", true), ("a.wav", false)] {
            var look: (() -> Void)?
            wc.editor.folderFinder.run = { work, deliver in look = { deliver(work()) } }
            wc.cueList.onFileDrop?(.replace(intro, sounds.appendingPathComponent(file)), 0)
            await assertEventually { look != nil }
            XCTAssertTrue(wc.cueList.beginCellEdit(fade, column: "name"))
            let editor = window.firstResponder
            XCTAssertTrue(editor is NSText)
            look?()
            if refused {
                await assertEventually { self.said == loc("edit.error.notASound") }
            } else {
                await assertEventually {
                    self.store.model?.cue(self.intro)?.raw["kind"]?["media"]?.stringValue?.hasSuffix("a.wav") == true
                }
            }
            XCTAssertNil(window.attachedSheet)
            XCTAssertTrue(window.firstResponder === editor, "still typed in")
            window.makeFirstResponder(wc.cueList.outlineView)
        }
    }

    /// A second drop while the first is read is one of its own; a workspace closed meanwhile takes its drop
    /// with it.
    func testASecondDropAndACloseWhileAFolderIsRead() async throws {
        let before = top.count
        let sounds = try folder("Sounds", ["a.wav", "b.wav"])
        let disk = holdDisk()
        drop([sounds], at: 1)
        drop([sounds.appendingPathComponent("b.wav")], at: 1)
        await assertEventually { self.wc.editor.dropReader.reading == 2 }
        disk.release()
        await assertEventually { self.top.count == before + 3 }
        XCTAssertEqual(Set(names(Array(top[1...3]))), ["a.wav", "b.wav"])
        XCTAssertEqual(top[4].id, fade, "both before the cue they were dropped before")

        let last = holdDisk()
        let editor = wc.editor
        drop([sounds], at: 1)
        await assertEventually { last.isAsked }
        alerts.saveChoices = [.dontSave]
        let closed = await app.closeWorkspace(try XCTUnwrap(app.windows.keys.first))
        XCTAssertTrue(closed)
        last.release()
        await read(editor.dropReader)
        XCTAssertTrue(app.windows.isEmpty)
    }

    /// Until what `reader` was asked has come back and been taken in.
    private func read(_ reader: DropReader) async {
        await assertEventually { reader.reading == 0 }
        try? await real.advance(seconds: 0)
    }

    func testPastTheMostCuesOfOneDropTheFooterSaysHowManyWereLeftOut() async throws {
        let most = DroppedFiles.Limits().files
        let before = top.count
        let many = try folder("Many", [])
        for n in 0..<most + 3 { try Data().write(to: many.appendingPathComponent("\(n).wav")) }
        drop([many], at: 1)
        await assertEventually { self.top.count == before + most }
        XCTAssertEqual(names([top[most]]), ["\(most - 1).wav"])
        await assertEventually { self.said == String(format: loc("edit.drop.over"), most, 3) }
    }

    func testInShowModeADroppedFolderMakesNothing() async throws {
        let sounds = try folder("Sounds", ["a.wav"])
        await wc.requestShowMode(true)
        await assertEventually { self.wc.isShowMode }
        XCTAssertFalse(drop([sounds], at: 1))
    }

    /// One file is wanted there, so a folder is refused as it was; beside it, on the row, it makes cues.
    func testAFolderOnTheTargetCellOfASoundCueIsRefused() async throws {
        let view = wc.cueList
        view.outlineView.expandItem(nil, expandChildren: true)
        let sounds = try folder("Sounds", ["a.wav"])
        let row = view.outlineView.row(forItem: try XCTUnwrap(view.node(intro)))
        XCTAssertEqual(store.model?.cue(intro)?.takesFile, true)
        let middle = { (column: String) -> NSPoint in
            let at = view.outlineView.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
            let cell = view.outlineView.frameOfCell(atColumn: at, row: row)
            return view.outlineView.convert(NSPoint(x: cell.midX, y: cell.midY), to: nil)
        }
        let on = NSOutlineViewDropOnItemIndex
        XCTAssertFalse(drop([sounds], in: intro, at: on, point: middle("target")))
        let before = top.count
        XCTAssertTrue(drop([sounds], in: intro, at: on, point: middle("name")))
        await assertEventually { self.top.count == before + 1 }
        XCTAssertEqual(names([top[1]]), ["a.wav"], "after the cue it was dropped on")
    }

    /// The bounds of the walk, on real folders.
    func testEachLimitEndsTheReadingOfAFolderAndSaysSo() throws {
        let show = try folder("Show", ["1.wav", "2.wav", "3.wav", "in/deep/4.wav"])
        func read(_ change: (inout DroppedFiles.Limits) -> Void) throws -> DroppedFiles {
            var limits = DroppedFiles.Limits()
            change(&limits)
            return try XCTUnwrap(DroppedFiles.read([show], limits: limits, stopped: { false }) { _ in })
        }
        let most = try read { $0.files = 2 }
        XCTAssertEqual(most.files.map(\.lastPathComponent), ["1.wav", "2.wav"])
        XCTAssertEqual(most.over, 2)
        XCTAssertFalse(most.cut)
        let shallow = try read { $0.depth = 1 }
        XCTAssertEqual(shallow.files.count, 3)
        XCTAssertTrue(shallow.cut)
        let deep = try read { $0.depth = 2 }
        XCTAssertEqual(deep.files.count, 4)
        XCTAssertFalse(deep.cut)
        let few = try read { $0.entries = 2 }
        XCTAssertLessThanOrEqual(few.files.count, 2)
        XCTAssertTrue(few.cut)
        let none = try read { $0.seconds = 0 }
        XCTAssertEqual(none.files, [])
        XCTAssertTrue(none.cut)
        XCTAssertNil(DroppedFiles.read([show], stopped: { true }) { _ in })
        // A folder nobody may read is said, and the others are taken.
        let shut = show.appendingPathComponent("in")
        try FileManager.default.setAttributes([.posixPermissions: 0], ofItemAtPath: shut.path)
        let part = try read { _ in }
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: shut.path)
        XCTAssertEqual(part.files.count, 3)
        XCTAssertTrue(part.cut)
    }
}
