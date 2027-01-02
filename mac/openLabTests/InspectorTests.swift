// SPDX-License-Identifier: GPL-3.0-or-later

import Darwin
import XCTest

@testable import openLab

final class CueTimeTests: XCTestCase {
    func testFormat() {
        XCTAssertEqual(CueTime.format(0), "00:00.00")
        XCTAssertEqual(CueTime.format(60), "01:00.00")
        XCTAssertEqual(CueTime.format(1.2345), "00:01.235")
        XCTAssertEqual(CueTime.format(3599.9994), "59:59.999")
        XCTAssertEqual(CueTime.format(3600), "1:00:00.00")
        XCTAssertEqual(CueTime.format(86400), "24:00:00.00")
        XCTAssertEqual(CueTime.format(-1), "")
        XCTAssertEqual(CueTime.format(.nan), "")
        XCTAssertEqual(CueTime.format(.infinity), "")
    }

    func testParseAcceptedForms() {
        let cases: [(String, Double)] = [
            ("0", 0), ("5", 5), ("5.5", 5.5), ("90", 90), ("01:00.00", 60), ("1:30", 90), ("1:30.25", 90.25),
            ("00:00.001", 0.001), ("1:00:00", 3600), ("24:00:00.00", 86400), ("  2.5 ", 2.5), ("0.0004", 0),
        ]
        for (text, seconds) in cases { XCTAssertEqual(CueTime.parse(text), seconds, text) }
    }

    func testParseRejects() {
        for text in [
            "", " ", "abc", "-1", "+1", "1e3", "nan", "inf", "1.", ".5", "1..2", "1:60", "1:2:3:4", ":30", "1::30",
            "60:00:00", "1:60:00", "24:00:00.001", "99999999999999999999", "1,5", "٣",
        ] {
            XCTAssertNil(CueTime.parse(text), text)
        }
    }

    func testRoundTrip() {
        for s in [0, 0.001, 1, 59.999, 60, 61.5, 3599.999, 3600, 7322.25, 86400] as [Double] {
            XCTAssertEqual(CueTime.parse(CueTime.format(s)), s, "\(s)")
        }
    }
}

final class EditCommandTests: XCTestCase {
    private func shape(_ c: Command) throws -> JSONValue? { JSONValue.parse(try c.json.text()) }

    /// #255: the group mode on the wire is the engine's own fixture, every variant: the app's encoding
    /// equals it. (The app only encodes this command; it never decodes one.)
    func testGroupModeCommandsMatchTheEnginesFixtures() throws {
        let id: ModelID = "00000000-0000-0000-0000-00000000000c"
        let modes: [(String, String, Bool, Bool)] = [
            ("timeline", "timeline", false, false),
            ("start_first_and_enter", "start_first_and_enter", false, false),
            ("start_first_and_go_to_next", "start_first_and_go_to_next", false, false),
            ("playlist", "playlist", true, false),
            ("start_random", "start_random", false, false),
        ]
        for (file, type, loop, shuffle) in modes {
            let fixture = try Fixtures.json("client", "command_set_group_mode_\(file)")["command"]
            let command = Command.setProperty(id, .groupMode(type: type, loop: loop, shuffle: shuffle))
            XCTAssertEqual(try shape(command), fixture, file)
            let value = try XCTUnwrap(fixture?["property"]?["value"])
            XCTAssertEqual(value["type"], .string(type), "\(file): the fixture holds the variant its name says")
        }
        // A loop/shuffle flag only travels with a playlist.
        let random = try shape(.setProperty(id, .groupMode(type: "start_random", loop: true, shuffle: true)))
        XCTAssertEqual(random, try Fixtures.json("client", "command_set_group_mode_start_random")["command"])
    }

    func testCommandShapesMatchCore() throws {
        let id: ModelID = "00000000-0000-0000-0000-00000000000a"
        // The fixture core's tests write (engine/fixtures/protocol/client/command.json).
        let fixture = try Fixtures.json("client", "command")["command"]
        XCTAssertEqual(try shape(.setProperty("00000000-0000-0000-0000-00000000000a", .name("Storm"))), fixture)
        let cases: [(Command, String)] = [
            (.setProperty(id, .notes("n")), #"{"type":"notes","value":"n"}"#),
            (.setProperty(id, .color("blue")), #"{"type":"color","value":"blue"}"#),
            (.setProperty(id, .flagged(true)), #"{"type":"flagged","value":true}"#),
            (.setProperty(id, .armed(false)), #"{"type":"armed","value":false}"#),
            (.setProperty(id, .preWait(1.5)), #"{"type":"pre_wait","value":1.5}"#),
            (.setProperty(id, .postWait(60)), #"{"type":"post_wait","value":60}"#),
            (.setProperty(id, .continueMode("auto_follow")), #"{"type":"continue_mode","value":"auto_follow"}"#),
            (.setProperty(id, .target("t")), #"{"type":"target","value":"t"}"#),
            (.setProperty(id, .target(nil)), #"{"type":"target","value":null}"#),
            (
                .setProperty(id, .groupMode(type: "playlist", loop: true, shuffle: false)),
                #"{"type":"group_mode","value":{"type":"playlist","loop":true,"shuffle":false}}"#
            ),
            (
                .setProperty(id, .groupMode(type: "start_random", loop: true, shuffle: true)),
                #"{"type":"group_mode","value":{"type":"start_random"}}"#
            ),
        ]
        for (command, property) in cases {
            let expected = JSONValue.parse(
                #"{"type":"set_cue_property","id":"\#(id)","property":\#(property)}"#)
            XCTAssertEqual(try shape(command), expected, property)
        }
        XCTAssertEqual(
            try shape(.setNumber(id, "7")),
            JSONValue.parse(#"{"type":"set_cue_numbers","numbers":[{"id":"\#(id)","number":"7"}]}"#))
        XCTAssertEqual(
            try shape(.setNumber(id, nil)),
            JSONValue.parse(#"{"type":"set_cue_numbers","numbers":[{"id":"\#(id)","number":null}]}"#))
    }

    /// The Wait/Fade duration and Load time properties encode as the engine's golden fixtures.
    func testDurationAndLoadTimeMatchTheFixtures() throws {
        let id: ModelID = "00000000-0000-0000-0000-00000000000c"
        let cases: [(String, CueProperty)] = [("duration", .duration(12.5)), ("load_to_time", .loadToTime(90.25))]
        for (name, property) in cases {
            let fixture = try Fixtures.json("client", "command_set_cue_\(name)")["command"]
            XCTAssertEqual(try shape(.setProperty(id, property)), fixture, name)
        }
    }
}

/// The inspector against the fake engine: the demo show (Intro #1, a fade cue targeting it, a
/// group of three audio cues).
@MainActor
final class InspectorTests: XCTestCase {
    static let intro = TestSnapshots.intro
    static let fade = TestSnapshots.fade
    static let door = TestSnapshots.door
    static let group = TestSnapshots.group
    static let list = TestSnapshots.mainList
    /// Over the engine's bound on a cue name (1024 bytes): the engine refuses it.
    static let tooLong = String(repeating: "x", count: 1100)

    /// The demo show on the real engine, the inspector's wire recorded (nil for the engine-free tests).
    private var rig: Rig!
    private var store: WorkspaceStore!

    /// What only reads the model or the controls needs no engine (and runs in engine-free runs).
    private static let engineFree = [
        "testEmptyAndMultipleStates", "testShowsTheSelectedCue", "testModeTabIsForGroupsOnly",
        "testSelectionFollowsTheCueList", "testTheChosenTab", "testTabsPickFromAList", "testAFallbackDoesNotChange",
        "testUnchangedSelectionMidEditKeepsTextAndMessage", "testDecimalCommaHasItsOwnMessage",
    ]
    private var vc: InspectorViewController!
    private var window: NSWindow!

    override func setUp() async throws {
        if Self.engineFree.contains(where: { name.contains($0) }) {
            store = try Rig.offline(TestSnapshots.show()).store
        } else {
            rig = try await Rig.open()
            store = rig.store
        }
        vc = InspectorViewController(store: store)
        // Deferred: no window-server window exists until one is ordered in, and these tests never
        // order it in (they use the window as the owner of the first responder). A window made at
        // once waits on the window server in setUp, and on a runner whose display driver has
        // stalled that wait never ends.
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 300), styleMask: [.titled], backing: .buffered,
            defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = vc.view
    }

    override func tearDown() async throws {
        window?.close()
        rig?.client.stop()
        (window, vc, rig, store) = (nil, nil, nil, nil)
    }

    private var commands: [JSONValue] {
        rig.wire.commands.compactMap { JSONValue.parse((try? $0.json.text()) ?? "") }
    }

    private var intro: Cue? { store.model?.cue(Self.intro) }

    /// Another client of the same workspace (another window, a second Mac), for changes made elsewhere.
    private func elsewhere(_ command: Command) async throws {
        let other = Rig(engine: rig.testEngine, workspace: rig.doc)
        let connected = await other.connect()
        XCTAssertTrue(connected)
        guard case .success = await other.store.send(command: command) else { return XCTFail("\(command)") }
        other.client.stop()
    }

    private func setModeElsewhere(_ mode: JSONValue) async throws {
        let cmd = Command(
            .object([
                "type": .string("set_cue_property"), "id": .string(Self.group.raw),
                "property": .object(["type": .string("group_mode"), "value": mode]),
            ]))
        try await self.elsewhere(cmd)
    }

    private func property(_ type: String, _ value: String, id: ModelID = intro) -> JSONValue? {
        JSONValue.parse(
            #"{"type":"set_cue_property","id":"\#(id)","property":{"type":"\#(type)","value":\#(value)}}"#)
    }

    private func edit(_ field: InspectorField, _ text: String) {
        if field == .notes {
            vc.notesView.string = text
        } else {
            vc.field(field)?.stringValue = text
        }
        vc.commit(field)
    }

    func testEmptyAndMultipleStates() {
        vc.setSelection([])
        XCTAssertFalse(vc.emptyLabel.isHidden)
        XCTAssertEqual(vc.emptyLabel.stringValue, loc("inspector.empty"))
        XCTAssertTrue(vc.tabView.isHidden)
        // Several cues: the inspector stays live (their shared tabs; the batch tests cover the rest).
        vc.setSelection([Self.intro, Self.fade])
        XCTAssertTrue(vc.emptyLabel.isHidden)
        XCTAssertFalse(vc.tabView.isHidden)
        vc.setSelection(["00000000-0000-0000-0000-0000000000ff"])  // no such cue
        XCTAssertFalse(vc.emptyLabel.isHidden)
        vc.setSelection([Self.intro])
        XCTAssertTrue(vc.emptyLabel.isHidden)
        XCTAssertFalse(vc.tabView.isHidden)
    }

    /// Several cues picked straight after none: the shared tabs' bar is drawn, as after a single cue.
    func testSeveralCuesAfterNoSelectionShowTheTabBar() {
        vc.setSelection([Self.intro])
        vc.setSelection([])
        XCTAssertTrue(vc.tabBar.isHidden)
        vc.setSelection([Self.intro, Self.door])
        XCTAssertFalse(vc.tabBar.isHidden, "the bar is back")
        let items = vc.tabView.tabViewItems.compactMap { $0.identifier as? String }
        XCTAssertTrue(items.count > 1, "\(items)")
        XCTAssertEqual(vc.tabBar.buttons.map(\.tabID), items, "one button per shared tab")
    }

    func testShowsTheSelectedCue() {
        vc.setSelection([Self.intro])
        XCTAssertEqual(vc.numberField.stringValue, "1")
        XCTAssertEqual(vc.nameField.stringValue, "Intro")
        XCTAssertEqual(vc.preWaitField.stringValue, "00:00.000")
        XCTAssertEqual(vc.continuePopup.indexOfSelectedItem, 0)
        XCTAssertEqual(vc.colourPopup.indexOfSelectedItem, 0)
        XCTAssertEqual(vc.armedCheck.state, .on)
        XCTAssertFalse(vc.targetField.isEditable, "an audio cue's file is chosen, not typed")
        vc.setSelection([Self.fade])
        XCTAssertTrue(vc.targetField.isEnabled)
        XCTAssertEqual(vc.targetField.stringValue, "1", "the target is shown by its number")
        vc.setSelection([TestSnapshots.rain])
        XCTAssertEqual(vc.colourPopup.selectedItem?.representedObject as? String, "blue")
        XCTAssertEqual(vc.flaggedCheck.state, .on)
    }

    func testEachFieldSendsItsCommand() async {
        vc.setSelection([Self.intro])
        edit(.name, "Storm")
        await assertEventually { self.commands.count == 1 }
        XCTAssertEqual(commands.last, property("name", #""Storm""#))
        edit(.notes, "line 1\nline 2")
        await assertEventually { self.commands.count == 2 }
        XCTAssertEqual(commands.last, property("notes", #""line 1\nline 2""#))
        edit(.preWait, "90")
        await assertEventually { self.commands.count == 3 }
        XCTAssertEqual(commands.last, property("pre_wait", "90"))
        await assertEventually("the field shows what was stored") { self.vc.preWaitField.stringValue == "01:30.000" }
        edit(.postWait, "0:02.5")
        await assertEventually { self.commands.count == 4 }
        XCTAssertEqual(commands.last, property("post_wait", "2.5"))
        edit(.number, " 12 ")
        await assertEventually { self.commands.count == 5 }
        XCTAssertEqual(
            commands.last,
            JSONValue.parse(
                #"{"type":"set_cue_numbers","numbers":[{"id":"\#(Self.intro)","number":"12"}]}"#))
        edit(.number, "")
        await assertEventually { self.commands.count == 6 }
        XCTAssertEqual(
            commands.last,
            JSONValue.parse(
                #"{"type":"set_cue_numbers","numbers":[{"id":"\#(Self.intro)","number":null}]}"#))
        // The engine stored each one.
        await assertEventually { self.intro?.number == nil }
        XCTAssertEqual(intro?.name, "Storm")
        XCTAssertEqual(intro?.raw["notes"]?.stringValue, "line 1\nline 2")
        XCTAssertEqual(intro?.raw["pre_wait"]?.doubleValue, 90)
        XCTAssertEqual(intro?.raw["post_wait"]?.doubleValue, 2.5)
    }

    func testPopupsAndChecksSendTheirCommands() async {
        vc.setSelection([Self.intro])
        vc.colourPopup.selectItem(at: InspectorViewController.colourItems.firstIndex(of: "green") ?? -1)
        _ = vc.colourPopup.target?.perform(vc.colourPopup.action, with: vc.colourPopup)
        await assertEventually { self.commands.count == 1 }
        XCTAssertEqual(commands.last, property("color", #""green""#))
        vc.continuePopup.selectItem(at: 1)
        _ = vc.continuePopup.target?.perform(vc.continuePopup.action, with: vc.continuePopup)
        await assertEventually { self.commands.count == 2 }
        XCTAssertEqual(commands.last, property("continue_mode", #""auto_continue""#))
        vc.flaggedCheck.state = .on
        _ = vc.flaggedCheck.target?.perform(vc.flaggedCheck.action, with: vc.flaggedCheck)
        await assertEventually { self.commands.count == 3 }
        XCTAssertEqual(commands.last, property("flagged", "true"))
        vc.armedCheck.state = .off
        _ = vc.armedCheck.target?.perform(vc.armedCheck.action, with: vc.armedCheck)
        await assertEventually { self.commands.count == 4 }
        XCTAssertEqual(commands.last, property("armed", "false"))
        await assertEventually("the engine stored them") { self.intro?.raw["armed"] == .bool(false) }
        XCTAssertEqual(intro?.raw["color"]?.stringValue, "green")
        XCTAssertEqual(intro?.raw["continue_mode"]?.stringValue, "auto_continue")
        XCTAssertEqual(intro?.raw["flagged"], .bool(true))
    }

    private func choose(_ popup: NSPopUpButton, _ i: Int) {
        popup.selectItem(at: i)
        _ = popup.target?.perform(popup.action, with: popup)
    }

    private func toggle(_ check: NSButton, _ on: Bool) {
        check.state = on ? .on : .off
        _ = check.target?.perform(check.action, with: check)
    }

    private func groupMode(_ json: String) -> JSONValue? {
        property("group_mode", json, id: Self.group)
    }

    func testModeTabIsForGroupsOnly() {
        let hasMode = { self.vc.tabView.tabViewItems.contains { $0.identifier as? String == "mode" } }
        vc.setSelection([Self.intro])
        XCTAssertFalse(hasMode())
        vc.setSelection([Self.group])
        XCTAssertTrue(hasMode())
        XCTAssertEqual(vc.groupModeRadios.map(\.state), [.on, .off, .off, .off, .off], "the demo group is a timeline")
        vc.setSelection([Self.fade])
        XCTAssertFalse(hasMode())
    }

    private var shownTab: String? { vc.tabView.selectedTabViewItem?.identifier as? String }

    /// A tab chosen with a click on the bar, as the user does.
    private func clickTab(_ id: String) throws {
        let button = try XCTUnwrap(vc.tabBar.buttons.first { $0.tabID == id }, id)
        button.performClick(nil)
        XCTAssertEqual(shownTab, id)
    }

    /// The sequence that first showed it: an Audio cue on Time & Loops, a Fade (which has no such tab), and
    /// back to the Audio cue shows Time & Loops again; the Fade shows its first tab meanwhile.
    func testTheChosenTabSurvivesACueThatLacksIt() throws {
        vc.setSelection([Self.intro])
        try clickTab("timeLoops")
        vc.setSelection([Self.fade])
        XCTAssertEqual(shownTab, "basics", "a Fade has no Time & Loops: its first tab")
        vc.setSelection([Self.group])
        XCTAssertEqual(shownTab, "basics")
        vc.setSelection([Self.intro])
        XCTAssertEqual(shownTab, "timeLoops")
        XCTAssertEqual(vc.tabBar.buttons.filter(\.isChosen).map(\.tabID), ["timeLoops"], "the bar agrees")
    }

    /// Moving between cue kinds keeps each tab's button: the bar shows the new kind's tabs in order with
    /// their titles, the others hidden and out of `buttons`, one chosen, all enabled, a click still
    /// choosing its tab. The Fade's Curve button turned off for a path comes back on for the next Fade.
    func testTabButtonsAreKeptAcrossCueKinds() throws {
        func titles() -> [String] { vc.tabBar.buttons.map(\.title) }
        func items() -> [String] { vc.tabView.tabViewItems.map(\.label) }
        vc.setSelection([Self.intro])
        let audio = vc.tabBar.buttons
        XCTAssertEqual(titles(), items())
        let basics = try XCTUnwrap(audio.first { $0.tabID == "basics" })
        let timeLoops = try XCTUnwrap(audio.first { $0.tabID == "timeLoops" })
        vc.setSelection([Self.fade])
        XCTAssertEqual(vc.tabBar.buttons.map(\.tabID), vc.tabView.tabViewItems.compactMap { $0.identifier as? String })
        XCTAssertEqual(titles(), items(), "the Fade's titles, in order")
        XCTAssertTrue(vc.tabBar.buttons.first === basics, "Basics is the same button")
        XCTAssertTrue(timeLoops.isHidden, "a tab the Fade lacks is hidden")
        XCTAssertFalse(timeLoops.isChosen)
        XCTAssertEqual(timeLoops.accessibilityValue() as? Int, 0)
        XCTAssertFalse(vc.tabBar.buttons.contains { $0.isHidden })
        XCTAssertEqual(vc.tabBar.buttons.filter(\.isChosen).map(\.tabID), ["basics"])
        let curve = try XCTUnwrap(vc.tabBar.buttons.first { $0.tabID == "curve" })
        try clickTab("curve")
        XCTAssertTrue(curve.isChosen)
        curve.isEnabled = false
        vc.setSelection([Self.group])
        XCTAssertTrue(curve.isHidden)
        vc.setSelection([Self.intro])
        XCTAssertEqual(titles(), items())
        XCTAssertTrue(vc.tabBar.buttons.contains { $0 === timeLoops }, "Time & Loops is back, the same button")
        XCTAssertFalse(timeLoops.isHidden)
        XCTAssertTrue(curve.isHidden)
        try clickTab("timeLoops")
        XCTAssertEqual(vc.tabBar.buttons.filter(\.isChosen).map(\.tabID), ["timeLoops"])
        vc.setSelection([Self.fade])
        XCTAssertTrue(curve.isEnabled, "on again for the next Fade, as a new button was")
        XCTAssertEqual(vc.tabBar.buttons.filter(\.isChosen).map(\.tabID), ["curve"], "the Fade's choice")
    }

    /// A fallback is not a choice: after a cue without the tab, nothing the user did changes it, and a
    /// tab clicked on that cue (a Fade's Curve) is remembered for Fades.
    func testAFallbackDoesNotChangeTheChosenTab() throws {
        vc.setSelection([Self.intro])
        try clickTab("io")
        vc.setSelection([Self.fade])
        XCTAssertEqual(shownTab, "basics")
        vc.setSelection([Self.group])
        vc.setSelection([Self.intro])
        XCTAssertEqual(shownTab, "io", "the fallbacks in between left the choice alone")
        vc.setSelection([Self.fade])
        try clickTab("curve")
        vc.setSelection([Self.intro])
        XCTAssertEqual(shownTab, "io", "a Fade's Curve choice is the Fade's own: the Audio cue keeps its I/O")
        vc.setSelection([Self.fade])
        XCTAssertEqual(shownTab, "curve")
    }

    func testTabsPickFromAListByTheRule() {
        XCTAssertEqual(InspectorViewController.shownTab(chosen: "io", wanted: ["basics", "io"]), "io")
        XCTAssertEqual(InspectorViewController.shownTab(chosen: "io", wanted: ["basics", "mode"]), "basics")
        XCTAssertEqual(InspectorViewController.shownTab(chosen: nil, wanted: ["basics", "mode"]), "basics")
        XCTAssertNil(InspectorViewController.shownTab(chosen: "io", wanted: []))
    }

    /// Group, Mode tab: one choice per mode with a line saying what it does; the Playlist tab, with loop and
    /// shuffle, only for a playlist.
    func testGroupModeTabShowsOneChoiceForEachModeWithALineAboutItAndPlaylistOptionsOnlyForAPlaylist() async {
        vc.setSelection([Self.group])
        XCTAssertEqual(
            vc.groupModeRadios.map(\.title), InspectorViewController.groupModes.map { loc("inspector.groupMode.\($0)") }
        )
        XCTAssertEqual(Set(vc.groupModeRadios.map(\.title)).count, 5, "five different names")
        vc.tabView.selectTabViewItem(withIdentifier: "mode")
        let shown = "mode"
        for (n, mode) in InspectorViewController.groupModes.enumerated() {
            vc.groupModeRadios[n].performClick(nil)
            await assertEventually("\(mode) is chosen") {
                self.vc.groupModeRadios.map(\.state) == (0..<5).map { $0 == n ? .on : .off }
            }
            XCTAssertEqual(vc.groupModeTitle.stringValue, loc("inspector.groupMode.\(mode)"))
            XCTAssertEqual(vc.groupModeAbout.stringValue, loc("inspector.groupMode.\(mode).about"), "the line about it")
            XCTAssertFalse(vc.groupModeAbout.stringValue.isEmpty)
            XCTAssertFalse(vc.groupModeAbout.isHidden)
            let playlist = mode == "playlist"
            // The tab comes and goes with the engine's answer.
            await assertEventually("only a playlist has its tab (\(mode))") { self.hasPlaylistTab == playlist }
            XCTAssertEqual(vc.tabView.selectedTabViewItem?.identifier as? String, shown, "the tab shown stays")
        }
    }

    private var hasPlaylistTab: Bool { vc.tabView.tabViewItems.contains { $0.identifier as? String == "playlist" } }

    func testEachGroupModeSendsItsCommand() async {
        vc.setSelection([Self.group])
        let expected = [
            (1, #"{"type":"playlist","loop":false,"shuffle":false}"#),
            (2, #"{"type":"start_first_and_enter"}"#),
            (3, #"{"type":"start_first_and_go_to_next"}"#),
            (4, #"{"type":"start_random"}"#),
            (0, #"{"type":"timeline"}"#),
        ]
        for (n, (index, mode)) in expected.enumerated() {
            vc.groupModeRadios[index].performClick(nil)
            await assertEventually { self.commands.count == n + 1 }
            XCTAssertEqual(commands.last, groupMode(mode), mode)
            // The popup alone proves nothing: it shows the choice before the engine has answered. And
            // the next choice must meet the new mode: the old one chosen again changes nothing.
            let type = JSONValue.parse(mode)?["type"]
            await assertEventually("the model answers") {
                self.store.model?.cue(Self.group)?.raw["kind"]?["mode"]?["type"] == type
                    && self.vc.groupModeRadios[index].state == .on
            }
        }
    }

    func testLoopAndShuffleOnlyForPlaylistAndSendWholeMode() async {
        vc.setSelection([Self.group])
        XCTAssertFalse(hasPlaylistTab, "a timeline has no loop or shuffle")
        vc.groupModeRadios[1].performClick(nil)
        await assertEventually { self.hasPlaylistTab }
        toggle(vc.groupLoopCheck, true)
        await assertEventually { self.commands.count == 2 }
        XCTAssertEqual(commands.last, groupMode(#"{"type":"playlist","loop":true,"shuffle":false}"#))
        toggle(vc.groupShuffleCheck, true)
        await assertEventually { self.commands.count == 3 }
        XCTAssertEqual(commands.last, groupMode(#"{"type":"playlist","loop":true,"shuffle":true}"#))
        vc.groupModeRadios[0].performClick(nil)
        await assertEventually { !self.hasPlaylistTab }
        // A playlist once more, it starts with neither.
        vc.groupModeRadios[1].performClick(nil)
        await assertEventually { self.hasPlaylistTab }
        XCTAssertEqual(vc.groupLoopCheck.state, .off)
        XCTAssertEqual(vc.groupShuffleCheck.state, .off)
    }

    func testGroupControlsFollowAModelChangeFromElsewhere() async throws {
        vc.setSelection([Self.group])
        try await setModeElsewhere(
            .object(["type": .string("playlist"), "loop": .bool(true), "shuffle": .bool(true)]))
        await assertEventually { self.vc.groupModeRadios[1].state == .on }
        XCTAssertEqual(vc.groupLoopCheck.state, .on)
        XCTAssertEqual(vc.groupShuffleCheck.state, .on)
        XCTAssertTrue(vc.groupLoopCheck.isEnabled)
        // With its tab open, as a remote's write of one of them over OSC arrives.
        vc.tabView.selectTabViewItem(withIdentifier: "playlist")
        for (loop, shuffle) in [(false, true), (true, false)] {
            try await setModeElsewhere(
                .object(["type": .string("playlist"), "loop": .bool(loop), "shuffle": .bool(shuffle)]))
            await assertEventually("loop \(loop), shuffle \(shuffle)") {
                self.vc.groupLoopCheck.state == (loop ? .on : .off)
                    && self.vc.groupShuffleCheck.state == (shuffle ? .on : .off)
            }
        }
    }

    func testRechoosingPlaylistKeepsLoopAndShuffleAndSendsNothing() async throws {
        vc.setSelection([Self.group])
        try await setModeElsewhere(
            .object(["type": .string("playlist"), "loop": .bool(true), "shuffle": .bool(true)]))
        await assertEventually { self.vc.groupShuffleCheck.state == .on }
        let before = commands.count
        vc.groupModeRadios[1].performClick(nil)
        // A command sent after it must be the very next one: the re-choice sent none.
        toggle(vc.groupShuffleCheck, false)
        await assertEventually { self.commands.count == before + 1 }
        XCTAssertEqual(commands.last, groupMode(#"{"type":"playlist","loop":true,"shuffle":false}"#))
        await assertEventually("the engine kept the loop") {
            self.store.model?.cue(Self.group)?.raw["kind"]?["mode"]
                == .object(["type": .string("playlist"), "loop": .bool(true), "shuffle": .bool(false)])
        }
    }

    func testGroupControlsAreLockedInShowMode() async {
        vc.setSelection([Self.group])
        vc.groupModeRadios[1].performClick(nil)
        await assertEventually { self.vc.groupLoopCheck.isEnabled }
        vc.isLocked = true
        for c in vc.groupModeRadios + [vc.groupLoopCheck, vc.groupShuffleCheck] {
            XCTAssertFalse(c.isEnabled)
        }
        vc.groupModeRadios[2].performClick(nil)
        await settle()
        XCTAssertEqual(commands.count, 1, "nothing is sent in Show Mode")
        vc.isLocked = false
        XCTAssertTrue(vc.groupModeRadios.allSatisfy(\.isEnabled))
        XCTAssertTrue(vc.groupLoopCheck.isEnabled)
    }

    func testTargetByNumber() async {
        vc.setSelection([Self.fade])
        edit(.target, "2.1")
        await assertEventually { self.commands.count == 1 }
        XCTAssertEqual(commands.last, property("target", #""\#(Self.door)""#, id: Self.fade))
        edit(.target, "")
        await assertEventually { self.commands.count == 2 }
        XCTAssertEqual(commands.last, property("target", "null", id: Self.fade))
        await assertEventually("the engine cleared it") {
            self.store.model?.cue(Self.fade)?.raw["kind"]?["target"] == .null
        }
    }

    func testInvalidInputRevertsWithoutSending() async {
        vc.setSelection([Self.fade])
        for text in ["abc", "-1", "25:00:00", "1:75", ""] {
            edit(.preWait, text)
            XCTAssertEqual(vc.preWaitField.stringValue, "00:00.000", text)
            XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.time"), text)
        }
        edit(.target, "99")
        XCTAssertEqual(vc.targetField.stringValue, "1")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.unknownTarget"))
        edit(.target, "")  // the fade has a target; clearing is valid, so this one sends
        await assertEventually { self.commands.count == 1 }
        vc.setSelection([Self.fade])
        edit(.number, "1")  // Intro's number
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.duplicateNumber"))
        XCTAssertEqual(vc.numberField.stringValue, "")
        vc.setSelection([Self.intro])
        edit(.target, "2.1")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.notApplicable"))
        await settle()
        XCTAssertEqual(commands.count, 1, "only the valid clear was sent")
    }

    func testUnchangedTextSendsNothing() async {
        vc.setSelection([Self.intro])
        edit(.name, "Intro")
        edit(.preWait, "0")
        edit(.number, "1")
        await settle()
        XCTAssertTrue(commands.isEmpty)
    }

    func testRefusedCommandRevertsAndWarns() async {
        vc.setSelection([Self.intro])
        edit(.name, Self.tooLong)  // over the engine's bound on a name: refused
        XCTAssertEqual(vc.nameField.stringValue, Self.tooLong)
        await assertEventually { self.vc.nameField.stringValue == "Intro" }
        XCTAssertTrue(vc.messageLabel.stringValue.contains(loc("inspector.refused").components(separatedBy: "%@")[0]))
        edit(.notes, String(repeating: "n", count: 70_000))  // over the bound on notes
        await assertEventually { self.vc.notesView.string == "" }
        XCTAssertEqual(intro?.name, "Intro", "the engine changed nothing")
    }

    func testExternalChangeUpdatesFieldsButNotTheOneBeingEdited() async throws {
        vc.setSelection([Self.intro])
        XCTAssertTrue(window.makeFirstResponder(vc.nameField))
        vc.nameField.currentEditor()?.string = "half typed"
        typed(.name, "half typed")
        XCTAssertTrue(vc.isEditing(.name))
        try await elsewhere(
            XCTUnwrap(
                Command.transaction([
                    .setProperty(Self.intro, .name("Renamed elsewhere")),
                    .setProperty(Self.intro, .notes("from another client")),
                    .setProperty(Self.intro, .preWait(2)),
                ])))
        await assertEventually { self.vc.notesView.string == "from another client" }
        XCTAssertEqual(vc.nameField.currentEditor()?.string, "half typed")
        XCTAssertEqual(vc.preWaitField.stringValue, "00:02.000")
        window.makeFirstResponder(nil)  // focus loss commits the typed name
        await assertEventually { self.commands.count == 1 }
        XCTAssertEqual(commands.last, property("name", #""half typed""#))
        await assertEventually("the typed name wins") { self.intro?.name == "half typed" }
    }

    /// A menu command can select another cue while a name is typed (a new cue, Select Cue by number;
    /// a playhead move cannot, `PlayheadFlowTests`): the name goes to the cue it was typed for, and
    /// the inspector shows the other cue's own name.
    func testASelectionTheAppChangesMidEditCommitsTheTypingToTheCueItWasTypedFor() async throws {
        vc.setSelection([Self.intro])
        XCTAssertTrue(window.makeFirstResponder(vc.nameField))
        vc.nameField.currentEditor()?.string = "half typed"
        typed(.name, "half typed")
        vc.setSelection([Self.fade])
        await assertEventually { self.commands.count == 1 }
        XCTAssertEqual(commands.last, property("name", #""half typed""#))
        XCTAssertNil(vc.nameField.currentEditor(), "editing ended")
        let fadeName = try XCTUnwrap(rig.store.model?.cue(Self.fade)?.raw["name"]?.stringValue)
        XCTAssertEqual(vc.nameField.stringValue, fadeName)
    }

    /// As above with the other cue on another tab: the typing goes to its own cue, the page left keeps neither the
    /// caret nor the typed text, and shown again on a third cue it has that cue's name.
    func testTypingInAPageTheNextCueLeavesGoesToItsOwnCueAndIsGoneWhenThePageIsShownAgain() async throws {
        vc.chosenTabs["fade"] = "curve"
        vc.setSelection([Self.intro])
        XCTAssertTrue(window.makeFirstResponder(vc.nameField))
        vc.nameField.currentEditor()?.string = "half typed"
        typed(.name, "half typed")
        vc.setSelection([Self.fade])
        XCTAssertEqual(vc.tabView.selectedTabViewItem?.identifier as? String, "curve")
        XCTAssertTrue(vc.nameField.isHiddenOrHasHiddenAncestor, "its page waits hidden")
        XCTAssertNil(vc.nameField.currentEditor())
        await assertEventually { self.commands.count == 1 }
        XCTAssertEqual(commands.last, property("name", #""half typed""#))
        vc.setSelection([TestSnapshots.door])
        XCTAssertFalse(vc.nameField.isHiddenOrHasHiddenAncestor)
        XCTAssertEqual(vc.nameField.stringValue, rig.store.model?.cue(TestSnapshots.door)?.raw["name"]?.stringValue)
        await settle()
        XCTAssertEqual(commands.count, 1, "nothing is sent for another cue")
    }

    func testEscCancelsTheEdit() async {
        vc.setSelection([Self.intro])
        XCTAssertTrue(window.makeFirstResponder(vc.nameField))
        vc.nameField.currentEditor()?.string = "never sent"
        XCTAssertTrue(
            vc.control(vc.nameField, textView: NSTextView(), doCommandBy: #selector(NSResponder.cancelOperation(_:))))
        await settle()
        XCTAssertEqual(vc.nameField.stringValue, "Intro")
        XCTAssertTrue(commands.isEmpty)
        XCTAssertNil(vc.nameField.currentEditor(), "editing ended")
    }

    /// The Time & Loops tab's button sends its toggle to the window's transport and follows what the engine
    /// says; the Basics tab has no Preview button.
    func testPreviewButtonFollowsTheRuntimeAndSendsToggles() async throws {
        var sent: [TransportAction] = []
        vc.onTransport = { action in
            sent.append(action)
            Task { _ = await self.store.transport(action) }
        }
        vc.setSelection([Self.intro])
        let button = vc.timeLoops.previewButton
        XCTAssertTrue(button.isEnabled)
        XCTAssertEqual(button.toolTip, loc("timeLoops.preview"))
        button.performClick(nil)
        XCTAssertEqual(sent, [.preview(cue: Self.intro)])
        try await rig.advance(0.1)
        await assertEventually("the engine previews it") { button.toolTip == loc("timeLoops.stopPreview") }
        button.performClick(nil)
        XCTAssertEqual(sent.last, .stopPreview(cue: Self.intro))
        try await rig.advance(0.1)
        await assertEventually("and stops") { button.toolTip == loc("timeLoops.preview") }
        let basics = try XCTUnwrap(vc.tabItems["basics"]?.view)
        XCTAssertFalse(
            allButtons(in: basics).contains { $0.title == loc("inspector.preview") },
            "QLab's Basics tab has no preview button")
    }

    private func allButtons(in view: NSView) -> [NSButton] {
        ((view as? NSButton).map { [$0] } ?? []) + view.subviews.flatMap { allButtons(in: $0) }
    }

    func testPreviewButtonIsDisabledForOtherKindsAndShowModeKeepsItUsable() throws {
        vc.setSelection([Self.group])
        XCTAssertFalse(vc.timeLoops.previewButton.isEnabled, "a group has no timeline to preview from")
        vc.setSelection([Self.fade])
        XCTAssertTrue(vc.fadePreviewButton.isEnabled, "a Fade's preview runs it on its target")
        vc.setSelection([])
        XCTAssertFalse(vc.timeLoops.previewButton.isEnabled)
        vc.setSelection([Self.intro])
        vc.isLocked = true
        XCTAssertTrue(vc.timeLoops.previewButton.isEnabled, "a preview edits nothing, so Show Mode leaves it")
    }

    func testSelectionFollowsTheCueList() throws {
        let list = CueListViewController(store: store)
        list.view.frame = NSRect(x: 0, y: 0, width: 800, height: 400)
        var seen: [[ModelID]] = []
        list.onSelectionChange = { seen.append($0) }
        list.select([Self.intro])
        XCTAssertTrue(seen.isEmpty, "a programmatic restore is not the user's choice")
        let row = list.outlineView.row(forItem: list.node(Self.fade))
        list.outlineView.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        XCTAssertEqual(seen.last, [Self.fade])
    }

    private func typed(_ f: InspectorField, _ text: String) {
        if f == .notes {
            vc.notesView.string = text
            vc.textDidChange(Notification(name: NSText.didChangeNotification, object: vc.notesView))
        } else if let tf = vc.field(f) {
            tf.stringValue = text
            vc.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: tf))
        }
    }

    func testUnchangedSelectionMidEditKeepsTextAndMessage() {
        vc.setSelection([Self.intro])
        typed(.name, "half")
        vc.messageLabel.stringValue = "keep me"
        vc.setSelection([Self.intro])
        XCTAssertEqual(vc.nameField.stringValue, "half")
        XCTAssertEqual(vc.messageLabel.stringValue, "keep me")
        XCTAssertTrue(vc.isEditing(.name))
    }

    func testFocusedButUntouchedFieldTakesExternalChange() async throws {
        vc.setSelection([Self.intro])
        XCTAssertTrue(window.makeFirstResponder(vc.nameField))
        typed(.name, "A")
        vc.commit(.name)  // a Save's commit: sent, field stays focused
        await assertEventually { self.commands.count == 1 }
        await assertEventually { self.store.model?.cue(Self.intro)?.name == "A" }
        try await elsewhere(.setProperty(Self.intro, .name("B")))
        await assertEventually { self.vc.nameField.stringValue == "B" }
        window.makeFirstResponder(nil)  // clicking away
        await settle()
        XCTAssertEqual(commands.count, 1, "nothing is re-sent for a field the user did not touch")
    }

    func testCueDeletedMidEditDropsTheEdit() async throws {
        vc.setSelection([Self.intro])
        typed(.name, "doomed")
        try await elsewhere(.removeCue(Self.intro))
        await assertEventually { !self.vc.emptyLabel.isHidden }
        vc.commit(.name)
        await settle()
        XCTAssertTrue(commands.isEmpty)
        let ok = await vc.commitPendingEdits()
        XCTAssertTrue(ok)
    }

    /// The refusal of an edit arrives while a newer one is being typed in the same field.
    func testRefusalDoesNotWipeANewerEditOfTheSameField() async {
        vc.setSelection([Self.intro])
        edit(.name, Self.tooLong)
        typed(.name, "second, still typing")  // before the engine's answer (it needs this turn to end)
        await assertEventually {
            self.vc.messageLabel.stringValue.contains(loc("inspector.refused").components(separatedBy: "%@")[0])
        }
        XCTAssertEqual(vc.nameField.stringValue, "second, still typing", "a dirty field is not reverted")
    }

    func testStaleRefusalDoesNotRevertWhileANewerEditIsInFlight() async {
        vc.setSelection([Self.intro])
        edit(.name, Self.tooLong)  // refused
        edit(.name, "second")  // sent before the first is answered, and accepted
        await assertEventually { self.commands.count == 2 }
        await assertEventually {
            self.vc.messageLabel.stringValue.contains(loc("inspector.refused").components(separatedBy: "%@")[0])
        }
        await assertEventually { self.intro?.name == "second" }
        await settle()
        XCTAssertEqual(vc.nameField.stringValue, "second", "the newest edit decides what shows")
    }

    func testSecondEditBeforeTheFirstResultSendsBoth() async {
        vc.setSelection([Self.intro])
        edit(.name, "one")
        edit(.name, "two")
        await assertEventually { self.commands.count == 2 }
        XCTAssertEqual(commands[0], property("name", #""one""#))
        XCTAssertEqual(commands[1], property("name", #""two""#))
        let ok = await vc.commitPendingEdits()
        XCTAssertTrue(ok)
        await assertEventually { self.intro?.name == "two" }
    }

    func testPendingEditsAreCommittedAndAwaited() async {
        vc.setSelection([Self.intro])
        typed(.name, "Storm")
        typed(.notes, "n")
        let ok = await vc.commitPendingEdits()
        XCTAssertTrue(ok)
        XCTAssertEqual(commands.count, 2)
        XCTAssertTrue(vc.dirty.isEmpty)
        XCTAssertEqual(intro?.name, "Storm", "committed and answered")
        XCTAssertEqual(intro?.raw["notes"]?.stringValue, "n")
    }

    func testRefusedPendingEditReportsFailure() async {
        vc.setSelection([Self.intro])
        typed(.name, Self.tooLong)
        let ok = await vc.commitPendingEdits()
        XCTAssertFalse(ok)
    }

    func testDecimalCommaHasItsOwnMessage() {
        vc.setSelection([Self.intro])
        edit(.preWait, "1,5")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.decimalComma"))
        edit(.preWait, "1,x")
        XCTAssertEqual(vc.messageLabel.stringValue, loc("inspector.invalid.time"))
    }
}

/// The Network message line: address, then space-separated typed arguments (CT-30).
final class NetworkMessageTests: XCTestCase {
    private func arg(_ type: String, _ value: JSONValue) -> JSONValue {
        .object(["type": .string(type), "value": value])
    }

    func testParsesEachArgumentType() throws {
        let parsed = try NetworkMessage.parse(#"/x 2 10.5 "two words" \T \F word -3 .5 7."#).get()
        XCTAssertEqual(parsed.address, "/x")
        XCTAssertEqual(
            parsed.args,
            [
                arg("int", .int(2)), arg("float", .double(10.5)), arg("string", .string("two words")),
                arg("bool", .bool(true)), arg("bool", .bool(false)), arg("string", .string("word")),
                arg("int", .int(-3)), arg("float", .double(0.5)), arg("float", .double(7)),
            ])
    }

    func testAddressIsKeptAsTypedEvenWhenBad() throws {
        let parsed = try NetworkMessage.parse("no-slash 1").get()
        XCTAssertEqual(parsed.address, "no-slash")
        XCTAssertEqual(parsed.args, [arg("int", .int(1))])
        XCTAssertEqual(try NetworkMessage.parse("   ").get().address, "")
    }

    func testUnreadableArgumentsAreRejected() {
        XCTAssertEqual(NetworkMessage.parse(#"/x "open"#), .failure(.unterminatedQuote))
        XCTAssertEqual(NetworkMessage.parse(#"/x \I"#), .failure(.unsupportedArgument))
        XCTAssertEqual(NetworkMessage.parse(#"/x 1 \N"#), .failure(.unsupportedArgument))
    }

    func testAnIntegerTooBigForThirtyTwoBitsStaysAString() throws {
        let args = try NetworkMessage.parse("/x 99999999999").get().args
        XCTAssertEqual(args, [arg("string", .string("99999999999"))])
        XCTAssertEqual(NetworkMessage.format(address: "/x", args: args), #"/x "99999999999""#)
    }

    func testSmallAndLargeFloatsReadBackAsTheSameNumber() throws {
        for value in [1e-5, 1.5e-12, 1e-30, 3.0e20, 1.0e30] {
            let sent = Double(Float(value))
            let text = NetworkMessage.format(address: "/x", args: [arg("float", .double(sent))])
            let back = try NetworkMessage.parse(text).get().args
            XCTAssertEqual(back.first?["type"]?.stringValue, "float", text)
            XCTAssertEqual(back.first?["value"]?.doubleValue, sent, text)
        }
    }

    func testAnEmptyAddressWithArgumentsReadsBackAsEmpty() throws {
        let args = [arg("int", .int(5)), arg("string", .string("a"))]
        let text = NetworkMessage.format(address: "", args: args)
        let back = try NetworkMessage.parse(text).get()
        XCTAssertEqual(back.address, "")
        XCTAssertEqual(back.args, args)
    }

    func testFormatReadsBackAsTheSameMessage() throws {
        let args = [
            arg("int", .int(5)), arg("float", .double(5)), arg("float", .double(0.1)),
            arg("string", .string("5")), arg("string", .string("")), arg("string", .string(#"say "hi" \ now"#)),
            arg("string", .string(#"\T"#)), arg("string", .string("plain")), arg("bool", .bool(false)),
        ]
        let text = NetworkMessage.format(address: "/a", args: args)
        let back = try NetworkMessage.parse(text).get()
        XCTAssertEqual(back.address, "/a")
        XCTAssertEqual(NetworkMessage.format(address: back.address, args: back.args), text)
        XCTAssertEqual(back.args.map { $0["type"]?.stringValue }, args.map { $0["type"]?.stringValue })
        XCTAssertEqual(back.args[5]["value"]?.stringValue, #"say "hi" \ now"#)
        XCTAssertEqual(NetworkMessage.format(address: "", args: []), "")
    }
}

/// The Network cue's Settings tab (CT-30; QLab 5, manual pp. 366-367, 371-372) on the real engine: the
/// operator picks a patch, types the message with real key events, clicks Send, and a socket the test
/// owns reads what really goes out. Each test is one flow of the issue's checklist.
@MainActor
final class NetworkInspectorTests: XCTestCase {
    private var app: AppController!
    var engine: TestEngine!
    private let wire = WireTap()
    private let sessionScheduler = ManualScheduler()
    private var doc: ModelID = "none"
    var wc: WorkspaceWindowController { openWindow(app?.windows[doc]) }
    var store: WorkspaceStore { wc.store }
    var inspector: InspectorViewController { wc.inspector }
    var list: ModelID { shownList(of: wc) }
    var one: UDPListener!
    private var two: UDPListener!
    var net: ModelID = "none"
    var memo: ModelID = "none"
    private let patch1: ModelID = "00000000-0000-0000-0000-0000000000b1"
    private let patch2: ModelID = "00000000-0000-0000-0000-0000000000b2"
    /// The workspace's own OSC port, for what a console on the network does.
    private var oscPort: UInt16 = 0

    override func setUp() async throws {
        oscPort = freeOscPort()
        engine = try await TestEngine.start(osc: true)
        one = try UDPListener()
        two = try UDPListener()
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
        app.isTextEditing = { [unowned self] in
            (app.windows[doc]?.window?.firstResponder as? NSText)?.isEditable == true
        }
        wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1400, height: 900), display: false)
        wc.window?.makeKeyAndOrderFront(nil)
        // The workspace has the patches "Network 1" and "Network 2", each to one of the test's sockets.
        func patch(_ id: ModelID, _ name: String, _ port: UInt16) -> JSONValue {
            .object([
                "id": .string(id.raw), "name": .string(name), "host": .string("127.0.0.1"),
                "port": .int(Int64(port)), "protocol": .string("udp"),
            ])
        }
        var setup: [Command] = (store.model?.networkPatches ?? []).map {
            Command(.object(["type": .string("remove_network_patch"), "id": .string($0.id.raw)]))
        }
        setup += [
            .addNetworkPatch(patch(patch1, "Network 1", one.port), index: 0),
            .addNetworkPatch(patch(patch2, "Network 2", two.port), index: 1),
        ]
        guard let all = Command.transaction(setup), case .success = await store.send(command: all) else {
            return XCTFail("patches")
        }
        await assertEventually { self.store.model?.networkPatches.count == 2 }
        // A Network cue (what Cmd-8 adds) with a memo after it, the cue selected, the Settings tab shown.
        let addedNet = await wc.editor.add(.network)
        net = try XCTUnwrap(addedNet)
        let addedMemo = await wc.editor.add(.memo)
        memo = try XCTUnwrap(addedMemo)
        await assertEventually { self.store.model?.cue(self.memo) != nil && self.store.model?.cue(self.net) != nil }
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net && self.store.engineHeads[self.list] == self.net }
        inspector.tabView.selectTabViewItem(withIdentifier: "network")
    }

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        engine?.stop()
    }

    /// Shift-Return and Option-Return in the message make a new line and keep the caret; no GO fires.
    func testShiftAndOptionReturnKeepTheCaretInTheNetworkMessage() async throws {
        let window = try XCTUnwrap(wc.window)
        for (name, flags) in [("Shift", NSEvent.ModifierFlags.shift), ("Option", .option)] {
            XCTAssertTrue(window.makeFirstResponder(inspector.networkMessageField))
            let editor = try XCTUnwrap(window.firstResponder as? NSTextView)
            editor.selectAll(nil)
            editor.insertText("/a", replacementRange: editor.selectedRange())
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: "\r",
                    charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36))
            if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
            let kept = try XCTUnwrap(window.firstResponder as? NSTextView, "\(name)-Return keeps the caret")
            XCTAssertEqual(kept.string, "/a\n", "\(name)-Return makes a new line")
            XCTAssertNotNil(app.handleKeyDown(try key(" ")), "\(name)-Return: Space types, no GO")
            window.makeFirstResponder(nil)
        }
        XCTAssertEqual(store.engineHeads[list], net, "no GO fired")
    }

    // MARK: Doing what the operator does

    func key(_ chars: String, code: UInt16 = 0) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: wc.window?.windowNumber ?? 0, context: nil, characters: chars,
                charactersIgnoringModifiers: chars, isARepeat: false, keyCode: chars == " " ? 49 : code))
    }

    /// Types `text` one key at a time through the app's key path and the window to its first responder.
    func type(_ text: String) throws {
        let window = try XCTUnwrap(wc.window)
        for ch in text {
            if let passed = app.handleKeyDown(try key(String(ch))) { window.sendEvent(passed) }
        }
    }

    func press(_ chars: String, code: UInt16) throws {
        let window = try XCTUnwrap(wc.window)
        if let passed = app.handleKeyDown(try key(chars, code: code)) { window.sendEvent(passed) }
    }

    func tab() throws { try press("\t", code: 48) }
    private func returnKey() throws { try press("\r", code: 36) }

    /// A click in the message field, then `text` replacing what is there.
    private func typeMessage(_ text: String) throws {
        let field = inspector.networkMessageField
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(field))
        field.currentEditor()?.selectAll(nil)
        if text.isEmpty { try press("\u{7f}", code: 51) } else { try type(text) }
    }

    func click(_ id: ModelID) { wc.cueList.selectAsUser([id]) }

    /// The Space key as the key monitor gets it, with the focus on the cue list.
    func go() throws {
        wc.window?.makeFirstResponder(nil)
        XCTAssertNil(app.handleKeyDown(try key(" ")), "Space is GO")
    }

    /// The next message `listener` got, running the engine's clock on until it comes.
    func received(_ listener: UDPListener) async -> String? {
        var got: String?
        _ = await eventually {
            try? await self.engine.advance(seconds: 0.1)
            got = got ?? listener.receiveMessage()
            return got != nil
        }
        return got
    }

    /// Runs the clock on for a while and says whether either socket heard anything.
    func quiet() async throws -> Bool {
        for _ in 0..<5 { try await engine.advance(seconds: 0.1) }
        await settle()
        return one.receiveMessage() == nil && two.receiveMessage() == nil
    }

    // MARK: What the window shows

    private func status(_ id: ModelID, _ index: Int) -> NSImageView? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard row >= 0, col >= 0, let cell = ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell,
            !cell.images[index].isHidden
        else { return nil }
        return cell.images[index]
    }

    func isBroken(_ id: ModelID) -> Bool { status(id, 1)?.accessibilityLabel() == loc("cue.state.broken") }

    private func targetCell(_ id: ModelID) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("target"))
        return (ov.view(atColumn: col, row: ov.row(forItem: node), makeIfNecessary: true) as? CueCell)?.label
            .stringValue
    }

    var kind: JSONValue? { store.model?.cue(net)?.raw["kind"] }

    private func choosePatch(at index: Int) {
        let popup = inspector.networkPatchPopup
        popup.selectItem(at: index)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
    }

    /// Types `text` in the message field, ends the typing with Tab and waits for the cue to hold it.
    func setMessageAndWait(_ text: String) async throws {
        try typeMessage(text)
        try tab()
        let parsed = try NetworkMessage.parse(text).get()
        await assertEventually("the cue holds the message") {
            self.kind?["address"]?.stringValue == parsed.address
                && NetworkMessage.format(address: "/", args: self.kind?["args"]?.arrayValue ?? [])
                    == NetworkMessage.format(address: "/", args: parsed.args)
        }
    }

    // MARK: Flows

    func testMessageAreaFillsTheSettingsTabFromTheFirstDrawAndOnReturn() throws {
        func assertFilled(_ when: String) throws {
            let field = inspector.networkMessageField
            let tabArea = try XCTUnwrap(inspector.tabView.selectedTabViewItem?.view)
            tabArea.layoutSubtreeIfNeeded()
            // Measured against the tab view's content area, not the item's own view, so a view that kept
            // its fitted width (the stack before it was pinned in a container) fails.
            let content = inspector.tabView.contentRect.width
            XCTAssertGreaterThan(content, 300, when)
            XCTAssertEqual(tabArea.frame.width, content, accuracy: 1, "\(when): the tab's view spans the tab")
            XCTAssertEqual(field.frame.width, content - 24, accuracy: 1, "\(when): fills the tab")
            // And its height: the area runs from under the patch row to the help line's (8 pt inset).
            let area = field.convert(field.bounds, to: tabArea)
            let foot = tabArea.isFlipped ? tabArea.bounds.maxY - area.maxY : area.minY
            XCTAssertEqual(foot, NetworkFadePanel.footHeight + 9, accuracy: 2, "\(when): reaches the help line")
            XCTAssertGreaterThan(area.height, tabArea.bounds.height / 2, when)
        }
        try assertFilled("first shown")
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        inspector.tabView.selectTabViewItem(withIdentifier: "network")
        try assertFilled("on return")
    }

    func testSettingsTabExists() {
        XCTAssertEqual(
            inspector.tabView.tabViewItems.map(\.label),
            [loc("inspector.tab.basics"), loc("inspector.tab.triggers"), loc("inspector.tab.network")])
        XCTAssertEqual(inspector.tabView.selectedTabViewItem?.identifier as? String, "network")
        XCTAssertEqual(inspector.networkPatchPopup.titleOfSelectedItem, "Network 1")
        XCTAssertEqual(inspector.networkMessageField.stringValue, "")
        XCTAssertEqual(inspector.networkSendButton.title, loc("inspector.network.send"))
        XCTAssertTrue(inspector.networkSendButton.isEnabled)
        XCTAssertTrue(isBroken(net), "a new cue has no message yet")
    }

    /// Network cue: the message area takes the tab's width, and is an area (more than one line high), at every inspector width.
    func testTheMessageAreaTakesTheTabsWidthAtEveryInspectorWidth() async throws {
        let window = try XCTUnwrap(wc.window)
        let origin = window.frame.origin
        for width in [1600.0, 1100.0, window.minSize.width] {
            window.setFrame(NSRect(origin: origin, size: NSSize(width: width, height: 800)), display: true)
            window.contentView?.layoutSubtreeIfNeeded()
            let field = inspector.networkMessageField
            let tab = inspector.tabView.convert(inspector.tabView.bounds, to: nil)
            let frame = field.convert(field.bounds, to: nil)
            XCTAssertEqual(
                frame.minX, tab.minX + 12, accuracy: 1, "at \(window.frame.width) pt the area starts at the tab's edge")
            XCTAssertEqual(
                frame.maxX, tab.maxX - 12, accuracy: 1, "at \(window.frame.width) pt it ends at the tab's far edge")
            XCTAssertGreaterThan(frame.height, 40, "an area, not one line")
            XCTAssertFalse(field.isHiddenOrHasHiddenAncestor)
            let patch = inspector.networkPatchPopup.convert(inspector.networkPatchPopup.bounds, to: nil)
            XCTAssertGreaterThanOrEqual(patch.minY, frame.maxY - 0.5, "the patch row is above the message")
        }
    }

    func testChooseADestination() async throws {
        let popup = inspector.networkPatchPopup
        XCTAssertEqual(
            popup.itemArray.filter { !$0.isSeparatorItem }.map(\.title),
            ["Network 1", "Network 2", loc("inspector.network.unpatched")])
        XCTAssertEqual(targetCell(net), "", "a Network cue takes no target: its cell is empty")
        try await setMessageAndWait("/lights/go 5")
        choosePatch(at: 1)
        await assertEventually { self.kind?["destination"]?.stringValue == self.patch2.raw }
        XCTAssertEqual(popup.titleOfSelectedItem, "Network 2")
        // GO sends to Network 2's host and port.
        try go()
        let got = await received(two)
        XCTAssertEqual(got, "/lights/go i:5")
        XCTAssertNil(one.receiveMessage(), "nothing went to Network 1")
        // Undo puts Network 1 back.
        await wc.editor.undo()
        await assertEventually { self.kind?["destination"]?.stringValue == self.patch1.raw }
        // GO moved the playhead and the selection with it: select the cue again.
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        await assertEventually { popup.titleOfSelectedItem == "Network 1" }
    }

    func testUnpatchedCueIsBroken() async throws {
        try await setMessageAndWait("/lights/go 5")
        await assertEventually { !self.isBroken(self.net) }
        let popup = inspector.networkPatchPopup
        choosePatch(at: popup.numberOfItems - 1)
        await assertEventually { self.isBroken(self.net) }
        XCTAssertEqual(popup.titleOfSelectedItem, loc("inspector.network.unpatched"))
        XCTAssertEqual(targetCell(net), "")
        let tip = try XCTUnwrap(status(net, 1)?.toolTip)
        XCTAssertTrue(tip.contains(loc("problem.network_patch_missing.none")), tip)
        // GO sends nothing and the playhead moves on.
        try go()
        await assertEventually { self.store.engineHeads[self.list] == self.memo }
        let silent = try await quiet()
        XCTAssertTrue(silent, "the broken cue sent nothing")
    }

    /// D5: a destination deleted under its cue reads the same on the tab as in the cue's problem:
    /// the pop-up's label says Destination, and it shows the deleted one chosen, not "no destination"
    /// or a blank; choosing that item again changes nothing.
    func testADeletedDestinationShowsAsDeletedOnTheSettingsTab() async throws {
        try await setMessageAndWait("/lights/go 5")
        await assertEventually { self.kind?["destination"]?.stringValue == self.patch1.raw }
        // Removed while a cue uses it, as another client or an old file can leave it.
        let remove = Command(
            .object([
                "type": .string("remove_network_patch"), "id": .string(patch1.raw), "even_if_used": .bool(true),
            ]))
        guard case .success = await store.send(command: remove) else { return XCTFail("remove") }
        await assertEventually { self.isBroken(self.net) }
        let popup = inspector.networkPatchPopup
        await assertEventually { popup.titleOfSelectedItem == loc("inspector.network.gone") }
        XCTAssertEqual(
            popup.itemArray.filter { !$0.isSeparatorItem }.map(\.title),
            ["Network 2", loc("inspector.network.unpatched"), loc("inspector.network.gone")])
        func walk(_ v: NSView) -> [NSView] { [v] + v.subviews.flatMap(walk) }
        let labels = walk(inspector.view).compactMap { ($0 as? NSTextField)?.stringValue }
        XCTAssertTrue(labels.contains(loc("inspector.network.patch")), "\(labels)")
        XCTAssertEqual(loc("inspector.network.patch"), "Destination")
        let tip = try XCTUnwrap(status(net, 1)?.toolTip)
        XCTAssertTrue(tip.contains(loc("problem.network_patch_missing")), tip)
        choosePatch(at: popup.numberOfItems - 1)
        let silent = try await quiet()
        XCTAssertTrue(silent)
        XCTAssertEqual(kind?["destination"]?.stringValue, patch1.raw, "the gone item stands for the cue's own value")
    }

    func testTypeAMessageAndTestSendIt() async throws {
        try typeMessage("/lights/go 5")
        XCTAssertTrue(inspector.dirty.contains(.message))
        try tab()
        await assertEventually("the message is stored") { self.kind?["address"]?.stringValue == "/lights/go" }
        await assertEventually { !self.isBroken(self.net) }
        inspector.networkSendButton.performClick(nil)
        let got = await received(one)
        XCTAssertEqual(got, "/lights/go i:5")
        // Reselecting another cue and back shows the same text.
        click(memo)
        await assertEventually { self.inspector.cue?.id == self.memo }
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        XCTAssertEqual(inspector.networkMessageField.stringValue, "/lights/go 5")
    }

    func testSendCommitsTextStillBeingTyped() async throws {
        try typeMessage("/typed 1")
        XCTAssertTrue(inspector.dirty.contains(.message), "still typing: no Tab, no Return")
        inspector.networkSendButton.performClick(nil)
        let got = await received(one)
        XCTAssertEqual(got, "/typed i:1", "what the field shows is what goes out")
    }

    /// Send with text still being typed, then Esc: the text is stored, and nothing is sent after the stop.
    func testEscCallsOffASendWaitingForItsText() async throws {
        try typeMessage("/typed 1")
        inspector.networkSendButton.performClick(nil)
        XCTAssertNotNil(app.handleKeyDown(try key("\u{1B}", code: 53)))
        await assertEventually("the text is stored") { self.kind?["address"]?.stringValue == "/typed" }
        let silent = try await quiet()
        XCTAssertTrue(silent, "nothing goes out after Esc")
    }

    func testSendEndsTheTypingSoSpaceFiresGo() async throws {
        try typeMessage("/typed 1")
        inspector.networkSendButton.performClick(nil)
        let first = await received(one)
        XCTAssertEqual(first, "/typed i:1")
        XCTAssertFalse(wc.window?.firstResponder is NSText, "the field no longer has the focus")
        XCTAssertNil(app.handleKeyDown(try key(" ")), "Space is GO, not a space in the field")
        let second = await received(one)
        XCTAssertEqual(second, "/typed i:1", "GO sent the cue")
        XCTAssertEqual(kind?["address"]?.stringValue, "/typed", "no space went into the message")
    }

    /// V on a selected Network cue sends its message once and changes no state.
    func testPreviewSelectedKeySendsTheNetworkCueMessageOnce() async throws {
        try await setMessageAndWait("/lights/go 5")
        await assertEventually("the cue is no longer broken") { !self.isBroken(self.net) }
        wc.window?.makeFirstResponder(nil)
        let before = store.cueStates[net]?.state
        XCTAssertEqual(before, .idle)
        XCTAssertNil(app.handleKeyDown(try key("v", code: 9)), "V is Preview Selected")
        let got = await received(one)
        XCTAssertEqual(got, "/lights/go i:5")
        let again = try await quiet()
        XCTAssertTrue(again, "sent once")
        XCTAssertEqual(store.cueStates[net]?.state, before, "no state change")
        XCTAssertTrue(store.previewing.isEmpty)
        XCTAssertEqual(store.playheads[list], net, "the playhead stays")
    }

    func testPreviewSelectedKeyOnADisarmedNetworkCueSendsNothing() async throws {
        try await setMessageAndWait("/lights/go 5")
        inspector.armedCheck.performClick(nil)
        await assertEventually("disarmed") { self.store.model?.cue(self.net)?.raw["armed"] == .bool(false) }
        wc.window?.makeFirstResponder(nil)
        XCTAssertNil(app.handleKeyDown(try key("v", code: 9)))
        let silent = try await quiet()
        XCTAssertTrue(silent, "a disarmed cue sends nothing")
    }

    func testSendFromADisarmedCueSendsNothing() async throws {
        try await setMessageAndWait("/lights/go 5")
        inspector.armedCheck.performClick(nil)
        await assertEventually("disarmed") { self.store.model?.cue(self.net)?.raw["armed"] == .bool(false) }
        inspector.networkSendButton.performClick(nil)
        let silent = try await quiet()
        XCTAssertTrue(silent, "a disarmed cue sends nothing, by hand or by GO")
    }

    func testSendWithNetworkOutputDisabledSendsNothingThenWorksAgain() async throws {
        try await setMessageAndWait("/lights/go 5")
        await assertEventually("a status came") {
            try? await self.engine.advance(seconds: 0.3)
            return self.store.status != nil
        }
        app.showOverrideControls()
        app.overrides.localOutputSwitch.performClick(nil)
        await assertEventually("network output is off") {
            try? await self.engine.advance(seconds: 0.3)
            return self.store.status?.networkOutput.localDisabled == true
        }
        inspector.networkSendButton.performClick(nil)
        let silent = try await quiet()
        XCTAssertTrue(silent, "Send respects the output override")
        app.overrides.localOutputSwitch.performClick(nil)
        await assertEventually("network output is back on") {
            try? await self.engine.advance(seconds: 0.3)
            return self.store.status?.networkOutput.localDisabled == false
        }
        inspector.networkSendButton.performClick(nil)
        let got = await received(one)
        XCTAssertEqual(got, "/lights/go i:5")
    }

    func testTypedArguments() async throws {
        let text = #"/x 2 10.5 "two words" \T"#
        try await setMessageAndWait(text)
        click(memo)
        await assertEventually { self.inspector.cue?.id == self.memo }
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        XCTAssertEqual(inspector.networkMessageField.stringValue, text)
        inspector.networkSendButton.performClick(nil)
        let got = await received(one)
        XCTAssertEqual(got, "/x i:2 f:10.5 s:two words T")
    }

    private var shownName: String? { store.model.flatMap { m in m.cue(net).map { m.listName($0) } } }

    /// The cue's patch is made to send `type`, as the settings' pop-up does.
    private func send(_ type: String) async throws {
        _ = try await store.send(command: .setNetworkPatch(patch1, "message", .string(type))).get()
        await assertEventually { self.inspector.cue?.sends.rawValue == type }
    }

    /// `text` in the message area, ended with Return, and the cue holding it.
    private func setText(_ text: String, stored: String? = nil) async throws {
        let field = inspector.networkMessageField
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
        try returnKey()
        await assertEventually("the cue holds the text") {
            (self.kind?["text"]?.stringValue ?? "") == stored ?? text && !self.inspector.dirty.contains(.message)
        }
    }

    private func bytes(_ listener: UDPListener) async -> String? {
        var got: Data?
        _ = await eventually {
            try? await self.engine.advance(seconds: 0.1)
            got = got ?? listener.receive()
            return got != nil
        }
        return got.map { String(decoding: $0, as: UTF8.self) }
    }

    /// Flow: the text goes out as typed, once, whatever length and fade the cue keeps for an OSC patch;
    /// the controls that mean nothing to it are off, and an unnamed cue reads its first line.
    func testATextPatchSendsWhatWasTyped() async throws {
        try typeDuration("10")
        await assertEventually { self.inspector.networkRatePopup.isEnabled }
        try await send("text")
        for (control, name) in [
            (inspector.networkFadePopup as NSControl, "fade"), (inspector.networkRatePopup, "rate"),
            (inspector.networkDurationField, "duration"),
            (inspector.durationField, "the Basics tab's duration"),
        ] { XCTAssertFalse(control.isEnabled, name) }
        XCTAssertTrue(inspector.networkFade.numberPopup.isHidden)
        XCTAssertEqual(inspector.durationField.stringValue, CueTime.precise(0))
        try await setText("@01 ON\r\n\"it's\"", stored: "@01 ON\n\"it's\"")
        await assertEventually { !self.isBroken(self.net) }
        await assertEventually { self.inspector.networkTokenHint.stringValue == loc("inspector.network.hintText") }
        XCTAssertEqual(shownName, "@01 ON")
        XCTAssertFalse(InspectorEdit.editsDuration(try XCTUnwrap(store.model?.cue(net)), media: nil), "nor in the list")
        inspector.networkSendButton.performClick(nil)
        let sent = await bytes(one)
        XCTAssertEqual(sent, "@01 ON\n\"it's\"")
        click(net)
        await assertEventually { self.store.engineHeads[self.list] == self.net }
        try go()
        let fired = await bytes(one)
        XCTAssertEqual(fired, "@01 ON\n\"it's\"")
        let silent = try await quiet()
        XCTAssertTrue(silent, "once, though the cue keeps ten seconds")
    }

    /// Flow: pairs of digits in either case go out as the bytes they name.
    func testAHexPatchSendsBytes() async throws {
        try await send("hex")
        try await setText("41 6f\n2D42")
        await assertEventually { self.inspector.networkTokenHint.stringValue == loc("inspector.network.hintHex") }
        inspector.networkSendButton.performClick(nil)
        let sent = await bytes(one)
        XCTAssertEqual(sent, "Ao-B")
    }

    /// Flow: what cannot be sent stays as typed and breaks the cue, each fault with its own words; put
    /// right, the cue is whole.
    func testAWrongMessageBreaksTheCue() async throws {
        for (type, text, problem) in [
            ("hex", "4", "odd_digits"), ("hex", "4G", "not_hex"), ("hex", "", "empty"),
            ("text", "caf\u{e9}", "not_ascii"), ("text", String(repeating: "a", count: 8193), "too_long"),
        ] {
            try await send(type)
            try await setText(text)
            let words = loc("problem.network_text_invalid.\(problem)")
            await assertEventually(problem) { self.status(self.net, 1)?.toolTip?.contains(words) == true }
            XCTAssertEqual(inspector.networkMessageField.stringValue, text)
            await assertEventually("the tab says why") { self.inspector.networkTokenHint.stringValue == words }
            XCTAssertEqual(inspector.networkTokenHint.textColor, MarkColour.caution, problem)
        }
        try await setText("cafe")
        await assertEventually { !self.isBroken(self.net) }
        await assertEventually { self.inspector.networkTokenHint.stringValue == loc("inspector.network.hintText") }
        XCTAssertEqual(inspector.networkTokenHint.textColor, .secondaryLabelColor)
    }

    /// Flow: the OSC message and the text are both kept while the patch's type changes and is undone,
    /// and the open tab, the name and the list follow.
    func testChangingTheTypeKeepsBothMessages() async throws {
        try await setMessageAndWait("/lights/go 5")
        try typeDuration("10")
        await assertEventually { self.inspector.networkRatePopup.isEnabled }
        try await send("text")
        try await setText("GO 5")
        XCTAssertEqual(InspectorEdit.restingDuration(try XCTUnwrap(store.model?.cue(net)), media: nil), nil)
        try await setText("")
        await assertEventually("no text") { self.isBroken(self.net) }
        try await send("osc")
        await assertEventually { !self.isBroken(self.net) }
        XCTAssertEqual(inspector.networkTokenHint.stringValue, loc("inspector.network.hint"), "no fault left over")
        XCTAssertEqual(inspector.networkTokenHint.textColor, .secondaryLabelColor)
        _ = try await store.undo().get()
        _ = try await store.undo().get()
        try await setText("GO 5")
        try await send("osc")
        XCTAssertEqual(inspector.networkMessageField.stringValue, "/lights/go 5")
        XCTAssertTrue(inspector.networkFadePopup.isEnabled)
        XCTAssertTrue(inspector.networkDurationField.isEnabled)
        XCTAssertEqual(InspectorEdit.restingDuration(try XCTUnwrap(store.model?.cue(net)), media: nil), 10)
        XCTAssertEqual(shownName, "/lights/go 5")
        _ = try await store.undo().get()
        await assertEventually { self.inspector.networkMessageField.stringValue == "GO 5" }
        XCTAssertFalse(inspector.networkFadePopup.isEnabled)
        XCTAssertEqual(shownName, "GO 5")
        // Sent to a patch of OSC messages, the cue is one again.
        choosePatch(at: 1)
        await assertEventually { self.inspector.networkMessageField.stringValue == "/lights/go 5" }
    }

    func testUnreadableArgumentsAreAVisibleWarningNotACrash() async throws {
        try await setMessageAndWait("/ok 1")
        try typeMessage(#"/ok "unclosed"#)
        try tab()
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.invalid.networkMessage"))
        XCTAssertEqual(inspector.networkMessageField.stringValue, "/ok 1", "the cue's own text is back")
        XCTAssertEqual(kind?["address"]?.stringValue, "/ok")
    }

    func testInvalidMessageIsAcceptedButBroken() async throws {
        try await setMessageAndWait("/fine 1")
        await assertEventually { !self.isBroken(self.net) }
        try typeMessage("no-slash 1")
        try tab()
        await assertEventually("broken") { self.isBroken(self.net) }
        XCTAssertEqual(inspector.networkMessageField.stringValue, "no-slash 1", "the text stays")
        let tip = try XCTUnwrap(status(net, 1)?.toolTip)
        XCTAssertTrue(tip.contains(loc("problem.network_message_invalid")), tip)
        inspector.networkSendButton.performClick(nil)
        let silent = try await quiet()
        XCTAssertTrue(silent, "Send does nothing")
        // Fixed: the broken marker clears.
        try typeMessage("/ok")
        try tab()
        await assertEventually("fixed") { !self.isBroken(self.net) && self.kind?["address"]?.stringValue == "/ok" }
        // Over the size bounds: refused, the field goes back, a notice says why.
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(inspector.networkMessageField))
        let huge = "/ok \"" + String(repeating: "a", count: 64 * 1024 + 1) + "\""
        let editor = try XCTUnwrap(inspector.networkMessageField.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText(huge, replacementRange: editor.selectedRange())
        try tab()
        await assertEventually("refused") {
            self.inspector.messageLabel.stringValue.hasPrefix(String(format: loc("inspector.refused"), ""))
                && self.inspector.networkMessageField.stringValue == "/ok"
        }
        XCTAssertEqual(kind?["args"], .array([]))
    }

    /// A console on the workspace's own OSC port (set as on its OSC settings page), connected with
    /// the passcode a new workspace has, which has every right.
    private func console() async throws -> OscTcpClient {
        _ = try await store.send(command: .setOscPort(oscPort)).get()
        let client = try XCTUnwrap(OscTcpClient(port: oscPort))
        let passcode = try XCTUnwrap(OscAccessTable(settings: store.model?.settings).rows.first?.passcode)
        client.send("/connect", string: passcode)
        try await engine.advance(seconds: 0.02)
        let connected = client.reply() ?? ""
        XCTAssertTrue(connected.contains("edit"), connected)
        return client
    }

    /// Types `text` in the Settings tab's Duration field and ends the typing with Tab.
    func typeDuration(_ text: String) throws {
        let field = inspector.networkDurationField
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(field))
        field.currentEditor()?.selectAll(nil)
        try type(text)
        try tab()
    }

    func choose(_ popup: NSPopUpButton, _ title: String) {
        popup.selectItem(withTitle: title)
        XCTAssertEqual(popup.titleOfSelectedItem, title)
        XCTAssertTrue(popup.sendAction(popup.action, to: popup.target))
    }

    /// Flow (CT-30, QLab 5 manual p. 366): with no duration the fade choice reads None, the rate is
    /// off and GO sends the message once. Typing a duration of 10 s makes the choice read Resend by
    /// itself and turns the rate on; the Basics tab's duration and the list's column show it.
    func testDurationZeroShowsNoFadeAndTypingTenSecondsMakesItResend() async throws {
        try await setMessageAndWait("/x 1")
        XCTAssertEqual(inspector.networkFadePopup.titleOfSelectedItem, loc("inspector.network.noFade"))
        XCTAssertFalse(inspector.networkRatePopup.isEnabled, "no duration: the rate counts for nothing")
        XCTAssertEqual(
            inspector.networkRatePopup.titleOfSelectedItem, String(format: loc("inspector.network.rate"), 30))
        XCTAssertEqual(inspector.networkDurationField.stringValue, CueTime.precise(0))
        try go()
        let sent = await received(one)
        XCTAssertEqual(sent, "/x i:1")
        let silent = try await quiet()
        XCTAssertTrue(silent, "sent once")
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        try typeDuration("10")
        await assertEventually("the cue holds the duration") { self.kind?["duration"]?.doubleValue == 10 }
        await assertEventually("the choice reads Resend") {
            self.inspector.networkFadePopup.titleOfSelectedItem == loc("inspector.network.resend")
        }
        XCTAssertEqual(kind?["fade_type"]?.stringValue, "none")
        XCTAssertTrue(inspector.networkRatePopup.isEnabled)
        XCTAssertEqual(inspector.networkDurationField.stringValue, CueTime.precise(10))
        XCTAssertEqual(inspector.durationField.stringValue, CueTime.precise(10), "the Basics tab shows it too")
        XCTAssertTrue(inspector.durationField.isEnabled, "and takes it typed")
    }

    /// Flow (CT-30, QLab 5 manual pp. 553-556): a console's `/cue/{n}/duration 4` on a cue with no
    /// duration makes it resend over 4 s; the inspector follows: the duration, Resend and the rate on.
    func testAnOscDurationWriteMakesTheCueResendAndTheInspectorFollows() async throws {
        let number = try XCTUnwrap(store.model?.cue(net)?.number, "a new cue has a number")
        let client = try await console()
        client.send("/cue/\(number)/duration", float: 4)
        await assertEventually("the cue holds the duration") {
            try? await self.engine.advance(seconds: 0.02)
            return self.kind?["duration"]?.doubleValue == 4
        }
        await assertEventually("the inspector follows") {
            self.inspector.networkDurationField.stringValue == CueTime.precise(4)
                && self.inspector.networkFadePopup.titleOfSelectedItem == loc("inspector.network.resend")
        }
        XCTAssertTrue(inspector.networkRatePopup.isEnabled)
    }

    /// Flow (CT-30, QLab 5 manual p. 555): a console's `/cue/{n}/fadeType 1` on a cue set to no fade
    /// reads back 1 and the inspector shows a 1D fade; 2 shows a 2D fade and 0 shows no fade again.
    func testAnOscFadeTypeWriteChangesTheFadeTheInspectorShows() async throws {
        try await setMessageAndWait("/x #v# #x# #y#")
        let number = try XCTUnwrap(store.model?.cue(net)?.number, "a new cue has a number")
        XCTAssertEqual(inspector.networkFadePopup.titleOfSelectedItem, loc("inspector.network.noFade"))
        let client = try await console()
        for (value, shape, title) in [
            (Float(1), "fade_1d", "inspector.network.fade1d"),
            (Float(2), "fade_2d", "inspector.network.fade2d"),
            (Float(0), "none", "inspector.network.noFade"),
        ] {
            client.send("/cue/\(number)/fadeType", float: value)
            await assertEventually("the cue holds \(shape)") {
                try? await self.engine.advance(seconds: 0.02)
                return self.kind?["fade_type"]?.stringValue == shape
            }
            await assertEventually("the inspector shows \(title)") {
                self.inspector.networkFadePopup.titleOfSelectedItem == loc(title)
            }
        }
    }

    /// The text the cue list draws in `column` of the Network cue's row.
    private func listText(_ column: String) -> String? {
        let ov = wc.cueList.outlineView
        guard let node = wc.cueList.node(net) else { return nil }
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        return (ov.view(atColumn: col, row: ov.row(forItem: node), makeIfNecessary: true) as? CueCell)?.label
            .stringValue
    }

    /// Gives the Network cue a 4 s resend of `/x 1` at 10 per second and leaves it selected.
    private func makeFourSecondResend() async throws {
        try await setMessageAndWait("/x 1")
        choose(inspector.networkRatePopup, String(format: loc("inspector.network.rate"), 10))
        try typeDuration("4")
        await assertEventually("the cue holds the duration") { self.kind?["duration"]?.doubleValue == 4 }
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
    }

    private func drain(_ listener: UDPListener) -> Int {
        var n = 0
        while listener.receiveMessage() != nil { n += 1 }
        return n
    }

    private func runState(_ id: ModelID) -> String? { status(id, 1)?.accessibilityLabel() }

    /// Flow (CT-30, QLab 5 manual p. 367): a Network cue with a duration resends its message, and the
    /// list shows it running with the time gone counting up, then idle with its duration again.
    func testATimedNetworkCueShowsRunningWithItsCountdownInTheListWhileItResends() async throws {
        try await makeFourSecondResend()
        XCTAssertEqual(listText("duration"), CueTime.format(4))
        try go()
        await assertEventually("the list shows the cue running") { self.runState(self.net) == loc("cue.state.running") }
        await assertEventually("the duration cell counts the time gone") {
            try? await self.engine.advance(seconds: 0.1)
            let t = self.listText("duration")
            return t != nil && t != CueTime.format(4) && t != CueTime.format(0)
        }
        try await engine.advance(seconds: 1)
        await settle()
        XCTAssertGreaterThan(drain(one), 5, "the message went on being sent")
        // Past the duration the cue ends: the mark goes and the cell reads the duration again.
        await assertEventually("the list shows the cue finished") {
            try? await self.engine.advance(seconds: 0.5)
            return self.runState(self.net) == nil && self.listText("duration") == CueTime.format(4)
        }
        _ = drain(one)
        let silent = try await quiet()
        XCTAssertTrue(silent, "no more messages after the duration")
    }

    /// Flow (CT-30, assumed as for other timed cues): Pause freezes the countdown and the sending,
    /// Resume goes on, Stop ends the cue and the sending, and Panic does the same.
    func testPauseResumeStopAndPanicOfARunningNetworkCueShowInTheList() async throws {
        try await makeFourSecondResend()
        try go()
        await assertEventually("running") { self.runState(self.net) == loc("cue.state.running") }
        try await engine.advance(seconds: 1)
        click(net)
        app.perform(.pauseResumeSelected)
        await assertEventually("the list shows it paused") { self.runState(self.net) == loc("cue.state.paused") }
        _ = try await quiet()  // the last progress report before the pause lands
        _ = drain(one)
        let frozen = listText("duration")
        let silentPaused = try await quiet()
        XCTAssertTrue(silentPaused, "nothing is sent while paused")
        XCTAssertEqual(listText("duration"), frozen, "the countdown stands still")
        app.perform(.pauseResumeSelected)
        await assertEventually("running again") { self.runState(self.net) == loc("cue.state.running") }
        let again = await received(one)
        XCTAssertEqual(again, "/x i:1", "sending carries on")
        app.perform(.stopSelected)
        await assertEventually("Stop ended the cue in the list") {
            try? await self.engine.advance(seconds: 0.1)
            return self.runState(self.net) == nil
        }
        _ = drain(one)
        let silentStopped = try await quiet()
        XCTAssertTrue(silentStopped, "nothing is sent after Stop")
        click(net)
        app.perform(.startSelected)
        await assertEventually("running a second time") { self.runState(self.net) == loc("cue.state.running") }
        app.perform(.panicSelected)
        await assertEventually("Panic ended the cue in the list") {
            try? await self.engine.advance(seconds: 0.1)
            return self.runState(self.net) == nil
        }
        _ = drain(one)
        let silentPanicked = try await quiet()
        XCTAssertTrue(silentPanicked, "nothing is sent after Panic")
    }

    /// Flows (CT-30, QLab 5 manual pp. 367-368): the rate chosen is the cue's; a 1D fade whose message
    /// has no `#v#` shows broken and sends nothing on GO while the next cue still goes; given the
    /// token it is whole again.
    func testChoosingARateAndAFadeWithoutItsTokenShowsTheCueBroken() async throws {
        try await setMessageAndWait("/x 1")
        try typeDuration("1")
        await assertEventually { self.inspector.networkRatePopup.isEnabled }
        choose(inspector.networkRatePopup, String(format: loc("inspector.network.rate"), 120))
        await assertEventually("the cue holds the rate") { self.kind?["fps"]?.doubleValue == 120 }
        XCTAssertEqual(inspector.networkTokenHint.stringValue, loc("inspector.network.hint"))
        XCTAssertEqual(inspector.networkTokenHint.textColor, .secondaryLabelColor)
        choose(inspector.networkFadePopup, loc("inspector.network.fade1d"))
        await assertEventually("the cue holds the fade") { self.kind?["fade_type"]?.stringValue == "fade_1d" }
        await assertEventually("shown broken") { self.isBroken(self.net) }
        await assertEventually("the help line says where the value goes") {
            self.inspector.networkTokenHint.textColor == MarkColour.caution
                && self.inspector.networkTokenHint.stringValue == loc("inspector.network.tokenHint1d")
        }
        inspector.view.window?.contentView?.layoutSubtreeIfNeeded()
        let hint = inspector.networkTokenHint.convert(inspector.networkTokenHint.bounds, to: nil)
        let message = inspector.networkMessageField.convert(inspector.networkMessageField.bounds, to: nil)
        XCTAssertLessThanOrEqual(hint.maxY, message.minY + 1, "under the message")
        XCTAssertGreaterThan(hint.height, 0)
        try go()
        let silent = try await quiet()
        XCTAssertTrue(silent, "a broken cue sends nothing")
        await assertEventually("the playhead went on") { self.store.engineHeads[self.list] == self.memo }
        click(net)
        await assertEventually { self.inspector.cue?.id == self.net }
        try await setMessageAndWait("/x #v#")
        await assertEventually("whole again") { !self.isBroken(self.net) }
        XCTAssertEqual(inspector.networkTokenHint.textColor, .secondaryLabelColor, "the token given: plain help")
        // A 2D fade wants both of its tokens; one is not enough.
        choose(inspector.networkFadePopup, loc("inspector.network.fade2d"))
        await assertEventually { self.inspector.networkTokenHint.stringValue == loc("inspector.network.tokenHint2d") }
        try await setMessageAndWait("/x #x#")
        XCTAssertEqual(inspector.networkTokenHint.textColor, MarkColour.caution, "#y# still missing")
        try await setMessageAndWait("/x #x# #y#")
        await assertEventually("both given") { self.inspector.networkTokenHint.textColor == .secondaryLabelColor }
    }

    func testShowModeLocksTheSettings() async throws {
        let controls: [NSControl] = [
            inspector.networkPatchPopup, inspector.networkMessageField, inspector.networkSendButton,
            inspector.networkFadePopup, inspector.networkDurationField,
        ]
        XCTAssertTrue(controls.allSatisfy(\.isEnabled))
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertTrue(controls.allSatisfy { !$0.isEnabled })
        await wc.requestShowMode(false)
        XCTAssertTrue(controls.allSatisfy(\.isEnabled), "Edit Mode re-enables them")
    }

    /// The playhead moves while the message is typed: the selection stays put, Space types a space,
    /// and the follow happens when the typing ends.
    func testAPlayheadMoveWhileTypingTheMessageIsHeldUntilTheTypingEnds() async throws {
        try typeMessage("/held")
        let moved = await store.transport(.setPlayhead(list: list, cue: memo))
        guard case .success = moved else { return XCTFail("\(moved)") }
        await assertEventually { self.store.engineHeads[self.list] == self.memo }
        XCTAssertEqual(inspector.cue?.id, net, "the selection stays while typing")
        XCTAssertEqual(inspector.networkMessageField.stringValue, "/held")
        try type(" 7")  // Space types a space; it does not fire GO
        XCTAssertEqual(inspector.networkMessageField.stringValue, "/held 7")
        try returnKey()
        await assertEventually("the held follow ran") { self.wc.cueList.selectedIDs() == [self.memo] }
        await assertEventually("the text went to the cue it was typed for") {
            self.store.model?.cue(self.net)?.raw["kind"]?["address"]?.stringValue == "/held"
        }
        let silent = try await quiet()
        XCTAssertTrue(silent, "no GO was fired by the typed Space")
    }
}

/// The Target row and drag-to-target (#494, QLab 5 manual pp. 94, 120, 126-127) on the real engine: the
/// "Targets" test show is 1 intro, pad (no number), 3 an unnamed Fade with no target and 4 note (a Memo).
/// A real drag is in `CueTargetUITests`; here a drop is what the table hands over, so every branch runs.
@MainActor
final class CueTargetFlowTests: XCTestCase {
    private static let intro: ModelID = "00000000-0000-0000-0000-000000000101"
    private static let pad: ModelID = "00000000-0000-0000-0000-000000000102"
    private static let fade: ModelID = "00000000-0000-0000-0000-000000000103"
    private static let memo: ModelID = "00000000-0000-0000-0000-000000000104"
    private static let on = NSOutlineViewDropOnItemIndex

    private var rig: Rig!
    private var wc: WorkspaceWindowController!
    private var inspector: InspectorViewController { wc.inspector }
    private var list: ModelID { wc.cueList.listID ?? "" }

    override func setUp() async throws {
        try await open("Targets")
    }

    override func tearDown() async throws {
        wc?.window?.close()
        wc = nil
        rig = nil
    }

    private func open(_ show: String) async throws {
        wc?.window?.close()
        rig = try await Rig.open(show)
        wc = WorkspaceWindowController(store: rig.store)
        wc.window?.makeKeyAndOrderFront(nil)
        await assertEventually { self.wc.cueList.roots.isEmpty == false }
        // The inspector reads where the patches play when it loads; that is not an edit under test.
        await assertEventually("the inspector's first read of where the patches play") {
            self.inspector.patchReading == nil
        }
    }

    // MARK: Doing what the operator does

    private func select(_ id: ModelID) async {
        wc.cueList.selectAsUser([id])
        await assertEventually { self.inspector.cue?.id == id }
        inspector.tabView.selectTabViewItem(at: 0)
    }

    /// Clicks in the Target field, replaces what is there with `text`, and presses Return.
    private func typeTarget(_ text: String) throws {
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(inspector.targetField.isEnabled)
        XCTAssertTrue(window.makeFirstResponder(inspector.targetField))
        let editor = try XCTUnwrap(inspector.targetField.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText(text, replacementRange: editor.selectedRange())
        editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
    }

    /// The button is drawn, enabled, and pressed.
    private func click(_ button: NSButton) throws {
        XCTAssertFalse(button.isHiddenOrHasHiddenAncestor)
        XCTAssertTrue(button.isEnabled)
        button.performClick(nil)
    }

    private func mouseDown(_ clicks: Int) throws {
        let field = inspector.targetField
        let event = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: field.convert(NSPoint(x: 4, y: 4), to: nil), modifierFlags: [],
                timestamp: 0, windowNumber: wc.window?.windowNumber ?? 0, context: nil, eventNumber: 0,
                clickCount: clicks, pressure: 1))
        // Direct: a press through the window only brings it forward when the app is not active (CI).
        field.mouseDown(with: event)
    }

    /// What dropping `dragged` on (or between) rows does, done.
    @discardableResult
    private func drop(
        _ dragged: [ModelID], on item: ModelID?, index: Int = on, targetColumn: Bool = true,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws -> CueListViewController.CueDrop {
        let nodes = dragged.compactMap { wc.cueList.node($0) }
        let planned = wc.cueList.cueDrop(
            nodes, item: item.flatMap { wc.cueList.node($0) }, index: index, inTargetColumn: targetColumn)
        let plan = try XCTUnwrap(planned, "the drop is refused", file: file, line: line)
        wc.cueList.perform(plan)
        return plan
    }

    /// A cue added with nothing selected: at the end of the list and with no target (a window opens with the
    /// playhead's cue selected, and a cue added then goes after it and a Start or Stop cue takes it as target).
    private func add(_ kind: NewCueKind) async throws -> ModelID {
        wc.cueList.outlineView.deselectAll(nil)
        let added = await wc.editor.add(kind)
        let id = try XCTUnwrap(added)
        await assertEventually { self.wc.cueList.node(id) != nil }
        return id
    }

    // MARK: What the window shows

    private func cell(_ column: String, _ id: ModelID) -> CueCell? {
        let o = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = o.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        return o.view(atColumn: col, row: o.row(forItem: node), makeIfNecessary: true) as? CueCell
    }

    private func targetCell(_ id: ModelID) -> String { cell("target", id)?.label.stringValue ?? "no cell" }
    private func nameCell(_ id: ModelID) -> String { cell("name", id)?.label.stringValue ?? "no cell" }
    private var order: [ModelID] { wc.cueList.roots.map(\.id) }
    private var original: [ModelID] { [Self.intro, Self.pad, Self.fade, Self.memo] }
    private func target(_ id: ModelID) -> String? { rig.store.model?.cue(id)?.raw["kind"]?["target"]?.stringValue }

    private func assertNoTargetShown(line: UInt = #line) {
        XCTAssertEqual(inspector.targetField.stringValue, "", line: line)
        XCTAssertTrue(inspector.targetField.isEnabled, line: line)
        XCTAssertEqual(inspector.targetNote.stringValue, loc("inspector.target.none"), line: line)
        XCTAssertFalse(inspector.targetNote.isHidden, line: line)
        XCTAssertFalse(inspector.clearTargetButton.isHidden, line: line)
        XCTAssertFalse(inspector.clearTargetButton.isEnabled, line: line)
        XCTAssertFalse(inspector.jumpTargetButton.isHidden, line: line)
        XCTAssertFalse(inspector.jumpTargetButton.isEnabled, line: line)
        XCTAssertEqual(targetCell(Self.fade), loc("cue.target.missing"), line: line)
    }

    // MARK: The issue's flows

    func testNoTargetShown() async throws {
        await select(Self.fade)
        assertNoTargetShown()
        XCTAssertEqual(targetCell(Self.fade), "?")
        XCTAssertTrue(inspector.chooseButton.isHidden, "a control cue is offered no file chooser")
    }

    func testTypeATargetNumber() async throws {
        await select(Self.fade)
        try typeTarget("1")
        await assertEventually { self.targetCell(Self.fade) == "1" }
        XCTAssertEqual(inspector.targetField.stringValue, "1")
        XCTAssertEqual(inspector.targetNote.stringValue, "intro")
        XCTAssertTrue(inspector.clearTargetButton.isEnabled)
        XCTAssertTrue(inspector.jumpTargetButton.isEnabled)
        XCTAssertEqual(inspector.messageLabel.stringValue, "")
    }

    func testTargetWithoutANumber() async throws {
        await select(Self.fade)
        await wc.editor.setTarget(of: [Self.fade], to: Self.pad)
        await assertEventually { self.targetCell(Self.fade) == "pad" }
        // The field holds a number and the name goes beside it, so there is nothing to type back.
        XCTAssertEqual(inspector.targetField.stringValue, "")
        XCTAssertEqual(inspector.targetNote.stringValue, "pad")
        XCTAssertTrue(inspector.jumpTargetButton.isEnabled)
    }

    func testClearTarget() async throws {
        await select(Self.fade)
        try typeTarget("1")
        await assertEventually { self.targetCell(Self.fade) == "1" }
        try click(inspector.clearTargetButton)
        await assertEventually { self.targetCell(Self.fade) == "?" }
        assertNoTargetShown()
        XCTAssertNil(target(Self.fade))
    }

    func testJumpToTarget() async throws {
        await select(Self.fade)
        try typeTarget("1")
        await assertEventually { self.inspector.jumpTargetButton.isEnabled }
        try click(inspector.jumpTargetButton)
        XCTAssertEqual(wc.cueList.selectedIDs(), [Self.intro], "the target's row is highlighted")
        let row = wc.cueList.outlineView.row(forItem: wc.cueList.node(Self.intro))
        XCTAssertTrue(wc.cueList.outlineView.rows(in: wc.cueList.outlineView.visibleRect).contains(row))
        await assertEventually { self.inspector.cue?.id == Self.intro }
        XCTAssertEqual(inspector.nameField.stringValue, "intro")
        await assertEventually { self.rig.store.engineHeads[self.list] == Self.intro }
        await assertEventually { self.wc.masthead.standbyField.stringValue.contains("intro") }
        let marker = try XCTUnwrap(cell("status", Self.intro)?.images[0])
        await assertEventually { !marker.isHidden }
    }

    func testFileTargetChooser() async throws {
        let wav = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).wav")
        XCTAssertTrue(FileManager.default.createFile(atPath: wav.path, contents: Data()))
        addTeardownBlock { try? FileManager.default.removeItem(at: wav) }
        var asked = 0
        var picked: URL?
        wc.pickFile = { _ in
            asked += 1
            return picked
        }
        await select(Self.intro)
        XCTAssertFalse(inspector.chooseButton.isHidden)
        XCTAssertFalse(inspector.targetField.isEditable, "the path is not typed in")
        let before = inspector.targetField.stringValue
        XCTAssertEqual(before, try showFolder() + "/media/a.wav", "the whole path, not the stored one")
        XCTAssertTrue(inspector.targetNote.isHidden)
        XCTAssertTrue(inspector.jumpTargetButton.isHidden, "a file has no cue to go to")
        // One click asks nothing; a cancelled chooser changes nothing.
        try mouseDown(1)
        XCTAssertEqual(asked, 0)
        try mouseDown(2)
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(inspector.targetField.stringValue, before)
        picked = wav
        try mouseDown(2)
        XCTAssertEqual(asked, 2)
        await assertEventually { self.inspector.targetField.stringValue == wav.standardizedFileURL.path }
        // The list's round button opens the same chooser, for the same cue.
        let round = try XCTUnwrap(cell("target", Self.intro)?.chooseButton)
        try click(round)
        XCTAssertEqual(asked, 3)
        // Show Mode offers no chooser.
        wc.setShowMode(true)
        try mouseDown(2)
        XCTAssertEqual(asked, 3)
        XCTAssertFalse(inspector.chooseButton.isEnabled)
    }

    /// A cue that takes no target shows the note alone, not an empty bordered box before it.
    func testNoTargetCueTypeDrawsNoEmptyFieldBesideTheNote() async throws {
        await select(Self.memo)
        XCTAssertTrue(inspector.targetField.isHidden)
        XCTAssertFalse(inspector.targetNote.isHidden)
    }

    func testNoTargetCueType() async throws {
        await select(Self.memo)
        XCTAssertFalse(inspector.targetField.isEnabled)
        XCTAssertEqual(inspector.targetField.stringValue, "")
        XCTAssertEqual(inspector.targetNote.stringValue, loc("inspector.target.notApplicable"))
        XCTAssertFalse(inspector.targetNote.isHidden)
        XCTAssertTrue(inspector.chooseButton.isHidden, "no chooser is offered")
        XCTAssertTrue(inspector.clearTargetButton.isHidden)
        XCTAssertTrue(inspector.jumpTargetButton.isHidden)
        XCTAssertEqual(targetCell(Self.memo), "", "the list shows nothing either")
    }

    func testDragTheActingCueOntoItsTarget() async throws {
        XCTAssertEqual(try drop([Self.fade], on: Self.intro), .setTarget([Self.fade], Self.intro))
        await assertEventually { self.targetCell(Self.fade) == "1" }
        XCTAssertEqual(order, original)
        XCTAssertEqual(nameCell(Self.fade), "fade intro", "its default name follows")
    }

    func testDragTheTargetOntoTheActingCue() async throws {
        XCTAssertEqual(try drop([Self.intro], on: Self.fade), .setTarget([Self.fade], Self.intro))
        await assertEventually { self.targetCell(Self.fade) == "1" }
        XCTAssertEqual(order, original)
    }

    func testDropBetweenRowsStillReorders() async throws {
        await wc.editor.setTarget(of: [Self.fade], to: Self.pad)
        await assertEventually { self.targetCell(Self.fade) == "pad" }
        try drop([Self.fade], on: nil, index: 1)
        await assertEventually { self.order == [Self.intro, Self.fade, Self.pad, Self.memo] }
        XCTAssertEqual(target(Self.fade), Self.pad.raw)
        XCTAssertEqual(targetCell(Self.fade), "pad")
    }

    // MARK: The rules around them

    /// The folder of the open show.
    private func showFolder() throws -> String {
        (try XCTUnwrap(rig.store.document?.path) as NSString).deletingLastPathComponent
    }

    /// A file in the show's folder is stored relative to it; the field shows the whole path all the same,
    /// when chosen and when the saved show is opened again.
    func testAFileInTheShowFolderShowsItsWholePathAfterAReopen() async throws {
        let folder = try showFolder()
        let path = try XCTUnwrap(rig.store.document?.path)
        let chosen = URL(fileURLWithPath: folder).appendingPathComponent("media/b.wav")
        try FileManager.default.copyItem(atPath: folder + "/media/a.wav", toPath: chosen.path)
        wc.pickFile = { _ in chosen }
        await select(Self.intro)
        try mouseDown(2)
        await assertEventually { self.inspector.targetField.stringValue == chosen.standardizedFileURL.path }
        guard case .success = await rig.store.save() else { return XCTFail("the save") }
        let closing = rig.doc
        guard case .success = await rig.testEngine.app.send({ .close(id: $0, doc: closing, discardChanges: false) })
        else { return XCTFail("the close") }
        wc.window?.close()
        let engine = rig.testEngine
        guard case .success(let ok) = await engine.request(.open(path: path)), case .opened(let doc)? = ok.data else {
            return XCTFail("the reopen")
        }
        rig = Rig(engine: engine, workspace: doc)
        let connected = await rig.connect()
        XCTAssertTrue(connected)
        wc = WorkspaceWindowController(store: rig.store)
        wc.window?.makeKeyAndOrderFront(nil)
        await assertEventually { self.wc.cueList.node(Self.intro) != nil }
        await select(Self.intro)
        XCTAssertEqual(inspector.targetField.stringValue, chosen.standardizedFileURL.path)
        XCTAssertEqual(inspector.targetField.toolTip, chosen.standardizedFileURL.path)
        _ = await rig.client.send({ .close(id: $0, doc: doc, discardChanges: true) })
    }

    /// The Target cell's file glyph follows the file on disk with no edit of the model: the engine's media
    /// watch reports the file gone, then back, and only a `problems` change reaches the list.
    func testAFileMovedAwayShowsATrashCanAndPutBackShowsTheFileGlyph() async throws {
        let folder = URL(fileURLWithPath: try showFolder())
        let file = folder.appendingPathComponent("media/a.wav")
        let away = folder.appendingPathComponent("media/a.wav.away")
        func missing() -> Bool { (rig.store.problems[Self.intro] ?? []).contains { $0.type == "media_missing" } }
        func glyph() -> (label: String?, image: Data?)? {
            guard let button = cell("target", Self.intro)?.chooseButton, !button.isHidden else { return nil }
            return (button.accessibilityLabel(), button.image?.tiffRepresentation)
        }
        await assertEventually { glyph()?.label == loc("inspector.target.choose") && !missing() }
        let present = try XCTUnwrap(glyph())
        let revision = rig.store.revision
        try FileManager.default.moveItem(at: file, to: away)
        await assertEventually("the watch reports the file gone") {
            try? await self.rig.advance(1)
            return missing()
        }
        await assertEventually { glyph()?.label == loc("cuelist.target.fileMissing") }
        // D4: the tip gives the whole next step, then the file's name; nothing is cut short.
        let tip = try XCTUnwrap(cell("target", Self.intro)?.chooseButton.toolTip)
        XCTAssertEqual(tip, loc("cuelist.target.fileMissing") + "\nmedia/a.wav")
        XCTAssertTrue(tip.contains("Find Missing Files."), tip)
        XCTAssertFalse(tip.contains("…"), tip)
        XCTAssertNotEqual(glyph()?.image, present.image, "a different glyph is drawn")
        try FileManager.default.moveItem(at: away, to: file)
        await assertEventually("the watch reports the file back") {
            try? await self.rig.advance(1)
            return !missing()
        }
        await assertEventually { glyph()?.label == loc("inspector.target.choose") }
        XCTAssertEqual(glyph()?.image, present.image, "the file glyph is back")
        XCTAssertEqual(rig.store.revision, revision, "no edit of the show was made")
    }

    /// QLab 5 lists a Network cue as taking no target: its Target cell is empty (no patch name, no `?`).
    func testANetworkCuesTargetCellIsEmpty() async throws {
        let net = try await add(.network)
        let cell = try XCTUnwrap(cell("target", net))
        XCTAssertEqual(cell.label.stringValue, "")
        XCTAssertTrue(cell.chooseButton.isHidden)
    }

    /// A Devamp cue made from the toolbar carries every field core requires; one without `devamp_mode`
    /// is a frame the engine cannot read, and the add never got an answer.
    func testANewDevampCueIsAcceptedByTheEngine() async throws {
        let id = try await add(.devamp)
        let mode = wc.cueList.node(id)?.cue.raw["kind"]?["devamp_mode"]?.stringValue
        XCTAssertEqual(mode, "current_slice")
    }

    /// `InspectorEdit.targetRejection` is a copy of core's `can_target`: every cue that takes a target, on
    /// every kind and every Group mode, must be refused exactly where the engine would mark it broken.
    func testTheTargetRulesMatchTheEngines() async throws {
        var targets: [(String, ModelID)] = []
        for kind in NewCueKind.allCases where kind != .group { targets.append((kind.wireType, try await add(kind))) }
        for mode in InspectorViewController.groupModes {
            let group = try await add(.group)
            let set = await rig.store.send(
                command: .setProperty(group, .groupMode(type: mode, loop: false, shuffle: false)))
            guard case .success = set else { return XCTFail("group mode \(mode)") }
            targets.append(("group \(mode)", group))
        }
        let sources = NewCueKind.allCases.filter { InspectorEdit.targetKinds.contains($0.wireType) }
        XCTAssertEqual(Set(sources.map(\.wireType)), InspectorEdit.targetKinds, "every kind that takes a target")
        var refused = 0
        for kind in sources {
            let source = try await add(kind)
            for (name, target) in targets {
                guard case .success = await rig.store.send(command: .setProperty(source, .target(target))) else {
                    return XCTFail("\(kind.wireType) on \(name)")
                }
                try await rig.advance()
                let cue = try XCTUnwrap(rig.store.model?.cue(source))
                let targetCue = try XCTUnwrap(rig.store.model?.cue(target))
                let ours = InspectorEdit.targetRejection(of: cue, target: targetCue) != nil
                let engine = (rig.store.problems[source] ?? []).contains { $0.type == "target_wrong_kind" }
                XCTAssertEqual(ours, engine, "\(kind.wireType) on \(name)")
                if ours { refused += 1 }
            }
        }
        XCTAssertGreaterThan(refused, 0, "the table reached the refused cases")
    }

    /// QLab 5's change log, pp. 5-7: the dragged cue becomes the target of the cue it lands on.
    func testBothCouldTargetEachOtherTheDraggedCueBecomesTheTarget() async throws {
        let start = try await add(.start)
        let stop = try await add(.stop)
        let before = order
        XCTAssertEqual(try drop([start], on: stop), .setTarget([stop], start))
        await assertEventually { self.target(stop) == start.raw }
        XCTAssertNil(target(start))
        XCTAssertEqual(try drop([stop], on: start), .setTarget([start], stop))
        await assertEventually { self.target(start) == stop.raw }
        XCTAssertEqual(target(stop), start.raw, "each is set only by a drop on it")
        XCTAssertEqual(order, before)
    }

    func testAFadeAcceptsOnlyWhatCanBeFaded() async throws {
        let start = try await add(.start)
        // Either way round the Start cue is the one that can act on the other.
        XCTAssertEqual(try drop([Self.fade], on: start), .setTarget([start], Self.fade))
        XCTAssertEqual(try drop([start], on: Self.fade), .setTarget([start], Self.fade))
        // A Memo holds no target and cannot be faded: this is a reorder, the target unchanged.
        XCTAssertEqual(try drop([Self.fade], on: Self.memo), .move([Self.fade], nil, 4))
        await assertEventually { self.order == [Self.intro, Self.pad, Self.memo, Self.fade, start] }
        XCTAssertNil(target(Self.fade))
    }

    /// QLab 5.0's change log: only the Target column sets a target, so a reorder cannot change one by accident.
    func testADropElsewhereOnARowOnlyReorders() async throws {
        XCTAssertEqual(try drop([Self.fade], on: Self.intro, targetColumn: false), .move([Self.fade], nil, 1))
        await assertEventually { self.order == [Self.intro, Self.fade, Self.pad, Self.memo] }
        XCTAssertNil(target(Self.fade))
    }

    func testADropOnItsOwnTargetCellChangesNothing() async throws {
        let log = CueEditingTests.SendLog(rig)
        guard case .move = try drop([Self.fade], on: Self.fade) else {
            return XCTFail("a cue cannot be its own target")
        }
        // The move runs in a task: this waits for it, and an undo would then find a step if it had sent one.
        await settle()
        try await rig.advance()
        // The clock step above is itself one request; a move would be a second.
        XCTAssertEqual(log.sent, 1, "it is already there: nothing but the clock step went to the engine")
        XCTAssertEqual(order, original)
        XCTAssertNil(target(Self.fade))
    }

    func testDraggingAgainDoesNotRetargetOrSendAnything() async throws {
        await wc.editor.setTarget(of: [Self.fade], to: Self.intro)
        await assertEventually { self.target(Self.fade) == Self.intro.raw }
        let log = CueEditingTests.SendLog(rig)
        await wc.editor.setTarget(of: [Self.fade], to: Self.intro)
        XCTAssertEqual(log.sent, 0, "already its target")
    }

    func testSeveralDraggedCuesAllTargetTheOneDroppedOnInOneUndoStep() async throws {
        let start = try await add(.start)
        let stop = try await add(.stop)
        // Each new cue started on the cue selected when it was made; the drop moves both to Intro.
        let before = [target(start), target(stop)]
        XCTAssertEqual(try drop([start, stop], on: Self.intro), .setTarget([start, stop], Self.intro))
        await assertEventually { self.targetCell(start) == "1" && self.targetCell(stop) == "1" }
        await wc.editor.undo()
        await assertEventually { [self.target(start), self.target(stop)] == before }
    }

    func testADropOnAGroupsTargetCellMakesItTheTargetAndAnywhereElseMovesIn() async throws {
        try await open("Demo")
        let group = TestSnapshots.group
        let stop = try await add(.stop)
        let before = order
        XCTAssertEqual(try drop([stop], on: group), .setTarget([stop], group))
        await assertEventually { self.target(stop) == group.raw }
        XCTAssertEqual(order, before, "not moved into it")
        guard
            case .move(_, group?, _)? = wc.cueList.cueDrop(
                [try XCTUnwrap(wc.cueList.node(stop))], item: wc.cueList.node(group), index: Self.on,
                inTargetColumn: false)
        else { return XCTFail("a drop on the rest of the row goes in") }
    }

    func testATypedNumberThatMatchesNoCueIsRefusedOnScreen() async throws {
        await select(Self.fade)
        let log = CueEditingTests.SendLog(rig)
        try typeTarget("99")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.invalid.unknownTarget"))
        assertNoTargetShown()
        XCTAssertEqual(log.sent, 0)
    }

    func testACueCannotTargetItself() async throws {
        await select(Self.fade)
        let log = CueEditingTests.SendLog(rig)
        try typeTarget("3")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.invalid.selfTarget"))
        assertNoTargetShown()
        XCTAssertEqual(log.sent, 0)
    }

    func testATypedTargetOfTheWrongKindIsRefusedOnScreen() async throws {
        await select(Self.fade)
        let log = CueEditingTests.SendLog(rig)
        try typeTarget("4")
        XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.invalid.wrongTargetKind"))
        assertNoTargetShown()
        XCTAssertEqual(log.sent, 0)
    }

    func testUndoOfATargetChange() async throws {
        try drop([Self.fade], on: Self.intro)
        await assertEventually { self.targetCell(Self.fade) == "1" }
        await select(Self.fade)
        await wc.editor.undo()
        await assertEventually { self.targetCell(Self.fade) == "?" }
        assertNoTargetShown()
        // With no target and no name the Fade has no default name: its Name cell is empty.
        XCTAssertEqual(nameCell(Self.fade), "")
        await wc.editor.redo()
        await assertEventually { self.targetCell(Self.fade) == "1" }
        XCTAssertEqual(inspector.targetNote.stringValue, "intro")
    }

    func testClearDropsANumberTypedAndNotCommitted() async throws {
        await select(Self.fade)
        try typeTarget("1")
        await assertEventually { self.target(Self.fade) == Self.intro.raw }
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(inspector.targetField))
        let editor = try XCTUnwrap(inspector.targetField.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText("4", replacementRange: editor.selectedRange())
        try click(inspector.clearTargetButton)
        await assertEventually { self.targetCell(Self.fade) == "?" }
        assertNoTargetShown()
        XCTAssertEqual(inspector.messageLabel.stringValue, "", "the dropped text was not checked")
        XCTAssertFalse(inspector.isEditing(.target))
    }

    /// A cue aimed at a cue list shows the list's number in its cell and field, its name beside the field,
    /// and the name in the cell once it has no number; never that the target is gone.
    func testATargetThatIsACueListShowsItsNumberOrElseItsName() async throws {
        await select(Self.fade)
        let effects = ModelID(UUID().uuidString.lowercased())
        for command: Command in [
            .addCueList(id: effects, name: "Effects", index: 1), .setCueListNumber(id: effects, number: "E"),
            .setProperty(Self.fade, .target(effects)),
        ] {
            guard case .success = await rig.store.send(command: command) else { return XCTFail("\(command)") }
        }
        await assertEventually { self.targetCell(Self.fade) == "E" }
        await assertEventually { self.inspector.targetNote.stringValue == "Effects" }
        XCTAssertEqual(inspector.targetField.stringValue, "E")
        XCTAssertTrue(inspector.clearTargetButton.isEnabled)
        guard case .success = await rig.store.send(command: .setCueListNumber(id: effects, number: nil)) else {
            return XCTFail("the number")
        }
        await assertEventually { self.targetCell(Self.fade) == "Effects" }
        XCTAssertEqual(inspector.targetField.stringValue, "")
        XCTAssertEqual(inspector.targetNote.stringValue, "Effects")
    }

    /// A render from an edit elsewhere must leave a number being typed alone.
    func testAModelChangeLeavesANumberBeingTyped() async throws {
        await select(Self.fade)
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(inspector.targetField))
        let editor = try XCTUnwrap(inspector.targetField.currentEditor() as? NSTextView)
        editor.insertText("1", replacementRange: editor.selectedRange())
        guard case .success = await rig.store.send(command: .setProperty(Self.intro, .name("overture"))) else {
            return XCTFail("the rename")
        }
        await assertEventually { self.nameCell(Self.intro) == "overture" }
        inspector.render()
        XCTAssertNotNil(inspector.targetField.currentEditor(), "still typing")
        XCTAssertEqual(inspector.targetField.currentEditor()?.string, "1")
        editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
        await assertEventually { self.targetCell(Self.fade) == "1" }
        XCTAssertEqual(inspector.targetNote.stringValue, "overture")
    }

    private func deleteFadesTarget() async {
        await wc.editor.setTarget(of: [Self.fade], to: Self.pad)
        await assertEventually { self.targetCell(Self.fade) == "pad" }
        await select(Self.pad)
        await wc.editor.deleteSelection()
        await select(Self.fade)
        await assertEventually { self.inspector.targetNote.stringValue == loc("inspector.target.missing") }
    }

    func testATargetThatWasDeletedCanBeClearedButNotJumpedTo() async throws {
        await deleteFadesTarget()
        // The inspector gives the reason in the list's words, with what to do.
        let reason = loc("inspector.target.missing").components(separatedBy: ".")[0]
        XCTAssertTrue(loc("problem.target_missing").hasPrefix(reason), reason)
        XCTAssertTrue(loc("inspector.target.missing").contains("Choose"))
        XCTAssertEqual(inspector.targetField.stringValue, "", "an empty field, not clipped text")
        XCTAssertEqual(targetCell(Self.fade), "?")
        XCTAssertFalse(inspector.jumpTargetButton.isEnabled)
        XCTAssertTrue(inspector.clearTargetButton.isEnabled)
        try click(inspector.clearTargetButton)
        await assertEventually { self.inspector.targetNote.stringValue == loc("inspector.target.none") }
        assertNoTargetShown()
    }

    func testPassingThroughTheFieldOfATargetThatWasDeletedChangesNothing() async throws {
        await deleteFadesTarget()
        let before = target(Self.fade)
        XCTAssertNotNil(before)
        let revision = rig.store.revision
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(inspector.targetField))
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(nil))
        await settle()
        try await rig.advance()
        XCTAssertEqual(target(Self.fade), before, "focus in and out of the field changed the target")
        XCTAssertEqual(rig.store.revision, revision, "no edit was made")
    }

    func testEmptyingTheFieldOfATargetThatWasDeletedClearsIt() async throws {
        await deleteFadesTarget()
        try typeTarget("")
        await assertEventually { self.inspector.targetNote.stringValue == loc("inspector.target.none") }
        XCTAssertNil(target(Self.fade))
    }

    func testJumpOpensTheCollapsedGroupsAroundTheTarget() async throws {
        try await open("Demo")
        let fade = TestSnapshots.fade
        let rain = TestSnapshots.rain
        await wc.editor.setTarget(of: [fade], to: rain)
        await assertEventually { self.target(fade) == rain.raw }
        wc.cueList.outlineView.collapseItem(wc.cueList.node(TestSnapshots.group))
        await select(fade)
        try click(inspector.jumpTargetButton)
        XCTAssertEqual(wc.cueList.selectedIDs(), [rain])
        await assertEventually { self.rig.store.engineHeads[self.list] == rain }
    }

    func testJumpFollowsATargetIntoAnotherList() async throws {
        let second: ModelID = "00000000-0000-0000-0000-0000000000a2"
        let added = await rig.store.send(command: .addCueList(id: second, name: "Second list", index: 1))
        guard case .success = added else { return XCTFail("no second list") }
        let other = ModelID(UUID().uuidString.lowercased())
        let memo = try XCTUnwrap(NewCueKind.memo.cueJSON(id: other, patch: nil, networkPatch: nil))
        guard case .success = await rig.store.send(command: .addCue(memo, list: second, parent: nil, index: 0)) else {
            return XCTFail("no cue in the second list")
        }
        let stop = try await add(.stop)
        guard case .success = await rig.store.send(command: .setProperty(stop, .target(other))) else {
            return XCTFail("no target")
        }
        await select(stop)
        await assertEventually { self.inspector.jumpTargetButton.isEnabled }
        try click(inspector.jumpTargetButton)
        XCTAssertEqual(wc.cueList.listID, second)
        XCTAssertEqual(wc.cueList.selectedIDs(), [other])
    }

    func testShowModeRefusesTargetEdits() async throws {
        await wc.editor.setTarget(of: [Self.fade], to: Self.intro)
        await assertEventually { self.targetCell(Self.fade) == "1" }
        await select(Self.fade)
        wc.setShowMode(true)
        await assertEventually { self.inspector.isLocked }
        XCTAssertFalse(inspector.targetField.isEnabled)
        XCTAssertFalse(inspector.clearTargetButton.isEnabled)
        XCTAssertNil(
            wc.cueList.cueDrop(
                [try XCTUnwrap(wc.cueList.node(Self.pad))], item: wc.cueList.node(Self.fade), index: Self.on,
                inTargetColumn: true))
        let log = CueEditingTests.SendLog(rig)
        await wc.editor.setTarget(of: [Self.fade], to: Self.pad)
        XCTAssertEqual(log.sent, 0, "a drop on its way is refused too")
    }
}

// MARK: Cues aimed at a cue list or cart (#1010), flows named after the issue's

extension CueTargetFlowTests {
    private static let effects: ModelID = "00000000-0000-0000-0000-0000000000e1"
    private static let spots: ModelID = "00000000-0000-0000-0000-0000000000e2"

    private func send(_ commands: Command..., line: UInt = #line) async {
        for command in commands {
            if case .failure(let error) = await rig.store.send(command: command) {
                XCTFail("\(command): \(error)", line: line)
            }
        }
    }

    /// The list "Effects", number E, with a Memo in it, and the empty cart "Spots", number S.
    private func addEffectsAndSpots() async throws {
        let memo = try XCTUnwrap(
            NewCueKind.memo.cueJSON(id: ModelID(UUID().uuidString.lowercased()), patch: nil, networkPatch: nil))
        await send(
            .addCueList(id: Self.effects, name: "Effects", index: 1),
            .setCueListNumber(id: Self.effects, number: "E"),
            .addCue(memo, list: Self.effects, parent: nil, index: 0),
            .addCart(id: Self.spots, name: "Spots", index: 2, grid: CartGrid(rows: 4, columns: 4)),
            .setCueListNumber(id: Self.spots, number: "S"))
        await assertEventually { self.rig.store.model?.targetCue(Self.spots)?.number == "S" }
    }

    private func broken(_ id: ModelID) -> Bool { rig.store.displayState(id).state == .broken }

    /// Opens the Target cell of `id`, types `text` in it (nil: leaves it as it is) and presses Return.
    private func typeInCell(_ text: String?, of id: ModelID) throws {
        XCTAssertTrue(wc.cueList.beginCellEdit(id, column: "target"))
        let editor = try XCTUnwrap(wc.cueList.cellEditor.currentEditor() as? NSTextView)
        if let text {
            editor.selectAll(nil)
            editor.insertText(text, replacementRange: editor.selectedRange())
        }
        editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
    }

    /// The drag of the sidebar row of `list`, over the `column` cell of `cue` at `height` of the row.
    private func drag(
        _ list: ModelID, over cue: ModelID, column: String = "target", height: CGFloat = 0.5,
        in view: CueListViewController? = nil
    ) throws -> ToolbarDrag {
        let sidebar = wc.sidebar
        let at = try XCTUnwrap(sidebar.lists.firstIndex { $0.id == list })
        let row = try XCTUnwrap(sidebar.listRows.firstIndex(of: .list(at)))
        let item = try XCTUnwrap(
            sidebar.tableView(sidebar.listTable, pasteboardWriterForRow: row) as? NSPasteboardItem)
        let view = view ?? wc.cueList
        let outline = view.outlineView
        outline.window?.contentView?.layoutSubtreeIfNeeded()
        let cell = outline.frameOfCell(
            atColumn: outline.column(withIdentifier: NSUserInterfaceItemIdentifier(column)),
            row: outline.row(forItem: try XCTUnwrap(view.node(cue))))
        let point = NSPoint(x: cell.midX, y: cell.minY + cell.height * height)
        return ToolbarDrag(item, from: sidebar.listTable, at: outline.convert(point, to: nil))
    }

    /// The list's answer to `drag` with AppKit proposing `cue`'s row, and whether it then took the drop.
    @discardableResult
    private func drop(_ drag: ToolbarDrag, on cue: ModelID, in view: CueListViewController? = nil)
        -> (shown: NSDragOperation, outlined: Bool, taken: Bool)
    {
        let view = view ?? wc.cueList
        let outline = view.outlineView
        let node = view.node(cue)
        let shown = view.outlineView(outline, validateDrop: drag, proposedItem: node, proposedChildIndex: Self.on)
        let outlined = view.targetOutline.superview === outline && view.targetOutline.kind == .sets
        let taken = view.outlineView(outline, acceptDrop: drag, item: node, childIndex: Self.on)
        XCTAssertNil(view.targetOutline.superview, "no outline is left behind")
        return (shown, outlined, taken)
    }

    /// T1, T3: a list's number, or a cart's, typed in the Target cell.
    func testT1AndT3AListsOrCartsNumberTypedInTheTargetCellIsTheTarget() async throws {
        try await addEffectsAndSpots()
        for (number, name, id) in [("E", "Effects", Self.effects), ("S", "Spots", Self.spots)] {
            let start = try await add(.start)
            await assertEventually { self.broken(start) }
            XCTAssertEqual(targetCell(start), "?")
            try typeInCell(number, of: start)
            await assertEventually { self.targetCell(start) == number && !self.broken(start) }
            XCTAssertEqual(target(start), id.raw)
            XCTAssertTrue(nameCell(start).hasSuffix(name), nameCell(start))
            // Active Cues names it the same way.
            let active = ActiveCueCell()
            wc.sidebar.fill(active, start)
            XCTAssertTrue(active.title.stringValue.hasSuffix(name), active.title.stringValue)
            await wc.editor.undo()
            await assertEventually { self.targetCell(start) == "?" && self.broken(start) }
            XCTAssertEqual(nameCell(start), "")
        }
    }

    /// T2: typed in the inspector, then cleared.
    func testT2AListsNumberTypedInTheInspectorAndCleared() async throws {
        try await addEffectsAndSpots()
        await select(Self.fade)
        try typeTarget("E")
        await assertEventually { self.inspector.targetNote.stringValue == "Effects" }
        XCTAssertEqual(inspector.targetField.stringValue, "E")
        XCTAssertTrue(inspector.jumpTargetButton.isEnabled)
        try click(inspector.clearTargetButton)
        await assertEventually { self.targetCell(Self.fade) == "?" && self.broken(Self.fade) }
        assertNoTargetShown()
    }

    /// T4: a list with no number dragged from the sidebar onto a Target cell, near the row's edge too, in
    /// this window and in a list window.
    func testT4AListDraggedFromTheSidebarOntoATargetCellIsTheTarget() async throws {
        try await addEffectsAndSpots()
        await send(.setCueListNumber(id: Self.effects, number: nil))
        let start = try await add(.start)
        let (before, shownList) = (order, list)
        let lists = rig.store.model?.cueLists.map(\.id)
        let result = drop(try drag(Self.effects, over: start, height: 0.05), on: start)
        XCTAssertEqual(result.shown, .move)
        XCTAssertTrue(result.outlined, "the cell is outlined as for a dragged cue")
        XCTAssertTrue(result.taken)
        await assertEventually { self.targetCell(start) == "Effects" }
        XCTAssertEqual(order, before)
        XCTAssertEqual(rig.store.model?.cueLists.map(\.id), lists)
        XCTAssertEqual(list, shownList, "the list on screen stays")
        await wc.editor.undo()
        await assertEventually { self.targetCell(start) == "?" }
        // The same onto a cell of a list window.
        let other = try XCTUnwrap(wc.openListWindow(shownList, present: false)).cueList
        XCTAssertTrue(drop(try drag(Self.effects, over: start, in: other), on: start, in: other).taken)
        await assertEventually { self.target(start) == Self.effects.raw }
    }

    /// Makes a real press or release the event the app is handling, as while AppKit tracks a click.
    private func handle(_ type: NSEvent.EventType) throws {
        let event = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: wc.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        NSApp.postEvent(event, atStart: true)
        _ = NSApp.nextEvent(matching: [.leftMouseDown, .leftMouseUp], until: nil, inMode: .default, dequeue: true)
        XCTAssertEqual(NSApp.currentEvent?.type, type)
    }

    /// A press on a list's row that may become a drag leaves the list on screen; the button coming up in
    /// place chooses it.
    func testT4ThePressThatStartsTheDragLeavesTheListOnScreen() async throws {
        try await addEffectsAndSpots()
        let (shownList, table) = (list, wc.sidebar.listTable)
        try handle(.leftMouseDown)
        table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        XCTAssertEqual(table.selectedRow, 1)
        XCTAssertEqual(list, shownList, "the button is still down")
        XCTAssertNil(inspector.shownCueList)
        // Carried off: the highlight goes back to the list on screen (as the drag's end does).
        wc.sidebar.syncSelection()
        XCTAssertEqual(table.selectedRow, 0)
        // Pressed again and let go in place: the table's action chooses it.
        table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        try handle(.leftMouseUp)
        wc.sidebar.rowClicked(1)
        XCTAssertEqual(list, Self.effects)
        XCTAssertEqual(inspector.shownCueList, Self.effects)
        // AppKit may select as the button comes up instead: chosen at once.
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        XCTAssertEqual(list, shownList)
    }

    /// T5: dropped anywhere else a list does nothing.
    func testT5AListDroppedAnywhereElseChangesNothing() async throws {
        try await addEffectsAndSpots()
        let start = try await add(.start)
        let devamp = try await add(.devamp)
        let retarget = try await add(.target)
        let (before, revision) = (order, rig.store.revision)
        for (cue, column) in [
            (start, "name"), (start, "number"), (Self.memo, "target"), (Self.intro, "target"), (devamp, "target"),
            (retarget, "target"),
        ] {
            let result = drop(try drag(Self.effects, over: cue, column: column), on: cue)
            XCTAssertEqual(result.shown, [], column)
            XCTAssertFalse(result.outlined, column)
            XCTAssertFalse(result.taken, column)
        }
        // Nor is a list of another workspace taken, whose lists can have the same ids.
        let item = NSPasteboardItem()
        item.setString(Self.effects.raw, forType: SidebarViewController.listDragType)
        let foreign = ToolbarDrag(item, from: NSTableView(), at: try drag(Self.effects, over: start).draggingLocation)
        XCTAssertFalse(drop(foreign, on: start).taken)
        await settle()
        XCTAssertEqual(order, before)
        XCTAssertEqual(rig.store.revision, revision)
    }

    /// T6: pairs that cannot be are refused where the operator typed.
    func testT6ADevampAndATargetCueRefuseAList() async throws {
        try await addEffectsAndSpots()
        for kind in [NewCueKind.devamp, .target] {
            let cue = try await add(kind)
            await select(cue)
            try typeTarget("E")
            XCTAssertEqual(inspector.messageLabel.stringValue, loc("inspector.invalid.wrongTargetKind"))
            XCTAssertEqual(targetCell(cue), "?")
            XCTAssertNil(target(cue))
        }
    }

    /// T7: a cue and a list with one number: typed, it is the cue; the list shows by its name.
    func testT7OneNumberOnACueAndAList() async throws {
        try await addEffectsAndSpots()
        await send(.setCueListNumber(id: Self.effects, number: "1"))
        let start = try await add(.start)
        try typeInCell("1", of: start)
        await assertEventually { self.target(start) == Self.intro.raw }
        XCTAssertTrue(drop(try drag(Self.effects, over: start), on: start).taken)
        await assertEventually { self.target(start) == Self.effects.raw }
        await assertEventually { self.targetCell(start) == "Effects" }
        try typeInCell(nil, of: start)
        await settle()
        XCTAssertEqual(target(start), Self.effects.raw, "a cell left as it was changes nothing")
        XCTAssertEqual(targetCell(start), "Effects")
        // The cue has the number no longer, and has it again.
        await send(.setNumber(Self.intro, "11"))
        await assertEventually { self.targetCell(start) == "1" }
        await send(.setNumber(Self.intro, "1"))
        await assertEventually { self.targetCell(start) == "Effects" }
        try typeInCell("1", of: start)
        await assertEventually { self.target(start) == Self.intro.raw }
    }

    /// A Target cell opened and left as it was changes nothing, whatever others did to the numbers while it was
    /// open: the target is never swapped for a cue or cleared. Nor is a name changed elsewhere put back.
    func testACellLeftAsItWasChangesNothingWhenNumbersChangeMeanwhile() async throws {
        try await addEffectsAndSpots()
        let start = try await add(.start)
        let cases: [(what: String, column: String, list: String?, cue: String, meanwhile: Command)] = [
            ("a cue takes its number", "target", "E", "1", .setNumber(Self.intro, "E")),
            ("the cue gives it up", "target", "E", "E", .setNumber(Self.intro, "1")),
            ("the list gets one", "target", nil, "1", .setCueListNumber(id: Self.effects, number: "20")),
            ("renamed", "name", "E", "1", .setProperty(start, .name("Elsewhere"))),
        ]
        for c in cases {
            await send(
                .setNumber(Self.intro, c.cue), .setCueListNumber(id: Self.effects, number: c.list),
                .setProperty(start, .target(Self.effects)))
            let shown = c.list != nil && c.list != c.cue ? "E" : "Effects"
            await assertEventually { self.targetCell(start) == shown }
            XCTAssertTrue(wc.cueList.beginCellEdit(start, column: c.column), c.what)
            let editor = try XCTUnwrap(wc.cueList.cellEditor.currentEditor() as? NSTextView)
            let before = rig.store.revision
            await send(c.meanwhile)
            await assertEventually { self.rig.store.revision > before }
            let revision = rig.store.revision
            editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
            XCTAssertNil(wc.cueList.editingCell, c.what)
            await settle()
            try await rig.advance()
            XCTAssertEqual(target(start), Self.effects.raw, c.what)
            XCTAssertEqual(rig.store.revision, revision, "\(c.what): no edit was made")
        }
        XCTAssertEqual(rig.store.model?.cue(start)?.name, "Elsewhere")
    }

    /// A Target emptied, in its cell or in the inspector, is cleared, also when a cue has come to have the
    /// list's number meanwhile and the target reads empty by then.
    func testATargetEmptiedIsClearedThoughItReadsEmptyByThen() async throws {
        try await addEffectsAndSpots()
        for inCell in [true, false] {
            await send(.setNumber(Self.intro, "1"), .setProperty(Self.fade, .target(Self.effects)))
            await select(Self.fade)
            await assertEventually {
                self.targetCell(Self.fade) == "E" && self.inspector.targetField.stringValue == "E"
            }
            if inCell {
                XCTAssertTrue(wc.cueList.beginCellEdit(Self.fade, column: "target"))
            } else {
                XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(inspector.targetField))
            }
            let field: NSTextField = inCell ? wc.cueList.cellEditor : inspector.targetField
            let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
            editor.selectAll(nil)
            editor.insertText("", replacementRange: editor.selectedRange())
            await send(.setNumber(Self.intro, "E"))
            await assertEventually { self.rig.store.model?.cue(Self.intro)?.number == "E" }
            editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
            await assertEventually("in the cell: \(inCell)") { self.target(Self.fade) == nil }
        }
    }

    /// T8: the cell, an unnamed cue's name, and the names made from that name follow the list.
    func testT8TheCellAndTheNamesFollowTheListsNameAndNumber() async throws {
        try await addEffectsAndSpots()
        let start = try await add(.start)
        let stop = try await add(.stop)
        await send(.setProperty(start, .target(Self.effects)), .setProperty(stop, .target(start)))
        await select(start)
        await send(.renameCueList(id: Self.effects, name: "Storm"), .setCueListNumber(id: Self.effects, number: "20"))
        await assertEventually { self.targetCell(start) == "20" && self.nameCell(start).hasSuffix("Storm") }
        XCTAssertTrue(nameCell(stop).hasSuffix("Storm"), nameCell(stop))
        XCTAssertEqual(inspector.targetField.stringValue, "20")
        XCTAssertEqual(inspector.targetNote.stringValue, "Storm")
        await send(.setCueListNumber(id: Self.effects, number: nil))
        await assertEventually { self.targetCell(start) == "Storm" }
    }

    /// T10: the list deleted while the cue aimed at it is shown, and brought back.
    func testT10TheListDeletedAndBroughtBack() async throws {
        try await addEffectsAndSpots()
        await send(.setProperty(Self.fade, .target(Self.effects)))
        await select(Self.fade)
        await assertEventually { self.targetCell(Self.fade) == "E" }
        await wc.sidebar.delete(list: Self.effects)
        await assertEventually { self.targetCell(Self.fade) == "?" && self.broken(Self.fade) }
        XCTAssertEqual(inspector.targetNote.stringValue, loc("inspector.target.missing"))
        XCTAssertFalse(inspector.jumpTargetButton.isEnabled)
        await wc.editor.undo()
        await assertEventually { self.targetCell(Self.fade) == "E" }
        XCTAssertEqual(inspector.targetNote.stringValue, "Effects")
    }

    /// T11: the show button and the Tools command go to the list as a click on its row does.
    func testT11ShowingATargetThatIsAListChoosesTheList() async throws {
        try await addEffectsAndSpots()
        let main = list
        await send(.setProperty(Self.fade, .target(Self.effects)))
        await select(Self.fade)
        await assertEventually { self.inspector.jumpTargetButton.isEnabled }
        await assertEventually { self.rig.store.engineHeads[main] == Self.fade }
        let heads = rig.store.engineHeads
        let ways: [() throws -> Void] = [
            { try self.click(self.inspector.jumpTargetButton) }, { self.wc.jumpToTargets() },
        ]
        for show in ways {
            wc.cueList.showList(main)
            await select(Self.fade)
            XCTAssertTrue(wc.canJumpToTargets)
            try show()
            XCTAssertEqual(list, Self.effects)
            XCTAssertEqual(inspector.shownCueList, Self.effects)
            let row = wc.sidebar.listRows[wc.sidebar.listTable.selectedRow]
            XCTAssertEqual(row, .list(1))
            await settle()
            try await rig.advance()
            XCTAssertEqual(rig.store.engineHeads, heads, "no playhead moves")
        }
    }

    /// T12: a long list name at the least window stays inside the Target cell and the inspector's row.
    func testT12ALongListNameIsCutAtTheLeastWindow() async throws {
        try await addEffectsAndSpots()
        let long = "Thunder, rain and wind effects for the whole of the second act and the storm after it"
        await send(
            .renameCueList(id: Self.effects, name: long), .setCueListNumber(id: Self.effects, number: nil),
            .setProperty(Self.fade, .target(Self.effects)))
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        await select(Self.fade)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(window.frame.size, window.minSize, "the name does not widen the window")
        let label = try XCTUnwrap(cell("target", Self.fade)?.label)
        XCTAssertEqual(label.stringValue, long)
        let column = wc.cueList.outlineView.column(withIdentifier: NSUserInterfaceItemIdentifier("target"))
        XCTAssertLessThanOrEqual(label.frame.width, wc.cueList.outlineView.tableColumns[column].width)
        func frame(_ v: NSView) -> NSRect { v.convert(v.bounds, to: nil) }
        let (note, clear) = (frame(inspector.targetNote), frame(inspector.clearTargetButton))
        XCTAssertEqual(inspector.targetNote.stringValue, long)
        XCTAssertEqual(inspector.targetNote.lineBreakMode, .byTruncatingTail)
        XCTAssertGreaterThanOrEqual(note.minX, frame(inspector.targetField).maxX)
        XCTAssertLessThanOrEqual(note.maxX, clear.minX)
        XCTAssertLessThanOrEqual(frame(inspector.jumpTargetButton).maxX, frame(inspector.tabView).maxX)
    }

    /// T13: a list dragged onto one of several selected cues sets that one; a number typed sets them all.
    func testT13SeveralCuesSelected() async throws {
        try await addEffectsAndSpots()
        var stops: [ModelID] = []
        for _ in 0..<3 { stops.append(try await add(.stop)) }
        wc.cueList.selectAsUser(stops)
        await assertEventually { self.inspector.shownIDs == stops }
        XCTAssertTrue(drop(try drag(Self.effects, over: stops[1]), on: stops[1]).taken)
        await assertEventually { self.target(stops[1]) == Self.effects.raw }
        XCTAssertNil(target(stops[0]))
        XCTAssertNil(target(stops[2]))
        inspector.tabView.selectTabViewItem(at: 0)
        try typeTarget("S")
        await assertEventually { stops.allSatisfy { self.target($0) == Self.spots.raw } }
        await wc.editor.undo()
        await assertEventually { self.target(stops[0]) == nil }
        XCTAssertEqual(target(stops[1]), Self.effects.raw, "one undo takes all three back")
        XCTAssertNil(target(stops[2]))
    }

    /// D8: a Fade aimed at a list has the tabs and controls of one aimed at a Group.
    func testD8AFadeAimedAtAListHasAGroupFadesTabsAndControls() async throws {
        try await addEffectsAndSpots()
        let group = try await add(.group)
        func seen() -> (tabs: [String], inputs: Bool, most: Double, takes: Bool) {
            (
                inspector.tabView.tabViewItems.compactMap { $0.identifier as? String },
                inspector.fadeLevels.matrix.showsInputs, inspector.fadeLevels.limits.max,
                inspector.canSetFadeLevelsFromTarget
            )
        }
        await send(.setProperty(Self.fade, .target(group)))
        await select(Self.fade)
        let wanted = seen()
        XCTAssertEqual(wanted.tabs, ["basics", "triggers", "curve", "fadeLevels"])
        await send(.setProperty(Self.fade, .target(Self.effects)))
        await assertEventually { self.inspector.targetNote.stringValue == "Effects" }
        let list = seen()
        XCTAssertEqual(list.tabs, wanted.tabs)
        XCTAssertEqual(list.inputs, wanted.inputs)
        XCTAssertEqual(list.most, wanted.most)
        XCTAssertEqual(list.takes, wanted.takes)
        // With only a rate to fade it has nothing to do on a list.
        let kind = try XCTUnwrap(rig.store.model?.cue(Self.fade)?.raw["kind"])
        var set = try XCTUnwrap(LevelSet(kind: kind))
        set.master = nil
        set.outputs = set.outputs.map { _ in LevelSet.Output(db: nil) }
        set.crosspoints = [:]
        let levels = try XCTUnwrap(set.json(into: kind)["levels"])
        let rate = JSONValue.object(["on": .bool(true), "to": .double(2)])
        await send(.setProperty(Self.fade, .kindFields(["levels": levels, "rate": rate])))
        await assertEventually { self.broken(Self.fade) }
        // Its row in Warnings has the name the cue list shows, and names the one tab it has to tick in.
        let model = try XCTUnwrap(rig.store.model)
        let row = try XCTUnwrap(WarningRows.make(store: rig.store).first { $0.cue == Self.fade })
        XCTAssertTrue(row.title.hasSuffix(model.listName(try XCTUnwrap(model.cue(Self.fade)))), row.title)
        let why = try XCTUnwrap(rig.store.problems[Self.fade]?.first { $0.type == "nothing_to_fade" })
        let levelsTab = [loc("inspector.tab.levels")]
        XCTAssertEqual(rig.store.tickingTabs(Self.fade), levelsTab)
        let words = ProblemText.problem(why, label: WarningRows.labeler(model), kind: "fade", tabs: levelsTab)
        XCTAssertTrue(row.detail.contains(words), row.detail)
        // Named in a sentence a list is its name alone.
        XCTAssertEqual(WarningRows.labeler(model)(Self.effects), "Effects")
    }

    /// X1: Show Mode sets no target; the show command still goes to the list.
    func testX1ShowModeRefusesAListAsATargetAndStillShowsIt() async throws {
        try await addEffectsAndSpots()
        await send(.setProperty(Self.fade, .target(Self.effects)))
        await select(Self.fade)
        let dragged = try drag(Self.spots, over: Self.fade)
        wc.setShowMode(true)
        await assertEventually { self.inspector.isLocked }
        XCTAssertFalse(drop(dragged, on: Self.fade).taken, "a drag under way as Show Mode comes on")
        XCTAssertNil(
            wc.sidebar.tableView(wc.sidebar.listTable, pasteboardWriterForRow: 1), "no list's row is dragged")
        XCTAssertFalse(wc.cueList.beginCellEdit(Self.fade, column: "target"))
        XCTAssertFalse(inspector.targetField.isEnabled)
        XCTAssertFalse(inspector.clearTargetButton.isEnabled)
        XCTAssertTrue(inspector.jumpTargetButton.isEnabled)
        XCTAssertEqual(target(Self.fade), Self.effects.raw)
        wc.jumpToTargets()
        XCTAssertEqual(list, Self.effects)
    }
}

/// Faults first found by using the release build, each as the flow that showed it, on the
/// real engine: the `Targets` show (cue 1 `intro`, `pad`, Fade 3 with no target, memo 4).
@MainActor
final class UserTestFlowTests: XCTestCase {
    private static let intro: ModelID = "00000000-0000-0000-0000-000000000101"
    private static let fade: ModelID = "00000000-0000-0000-0000-000000000103"
    private static let memo: ModelID = "00000000-0000-0000-0000-000000000104"

    private var rig: Rig!
    private var wc: WorkspaceWindowController!
    private var inspector: InspectorViewController { wc.inspector }
    private var list: ModelID { wc.cueList.listID ?? "" }

    override func setUp() async throws {
        rig = try await Rig.open("Targets")
        wc = WorkspaceWindowController(store: rig.store)
        let store = rig.store
        wc.onCueAction = { action in Task { _ = await store.transport(action) } }
        wc.window?.makeKeyAndOrderFront(nil)
        await assertEventually { self.wc.cueList.roots.isEmpty == false }
    }

    override func tearDown() async throws {
        wc?.window?.close()
        wc = nil
        rig = nil
    }

    private func select(_ id: ModelID) async {
        wc.cueList.selectAsUser([id])
        await assertEventually { self.inspector.cue?.id == id }
    }

    private func cell(_ column: String, _ id: ModelID) -> CueCell? {
        let o = wc.cueList.outlineView
        guard let node = wc.cueList.node(id) else { return nil }
        let col = o.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        return o.view(atColumn: col, row: o.row(forItem: node), makeIfNecessary: true) as? CueCell
    }

    private func target(_ id: ModelID) -> String? { rig.store.model?.cue(id)?.raw["kind"]?["target"]?.stringValue }

    private func start(_ id: ModelID) async throws {
        guard case .success = await rig.store.transport(.start(cue: id)) else { return XCTFail("start") }
        try await rig.advance(0.2)
    }

    /// The Fade targets `intro` and fades its main level, so the engine no longer counts it broken.
    private func aimFadeAtIntro() async {
        await wc.editor.setTarget(of: [Self.fade], to: Self.intro)
        await assertEventually { self.target(Self.fade) == Self.intro.raw }
        let levels = JSONValue.object([
            "master_db": .double(-6), "output_db": .array([]), "crosspoints": .array([]),
        ])
        guard case .success = await rig.store.send(command: .setProperty(Self.fade, .kindFields(["levels": levels])))
        else { return XCTFail("the Fade's level") }
        await assertEventually { (self.rig.store.problems[Self.fade] ?? []).isEmpty }
    }

    /// Every word a drawn control of the inspector shows: titles, texts, placeholders and menu items.
    private func inspectorWords() -> [String] {
        var words: [String] = []
        func walk(_ view: NSView) {
            if view.isHiddenOrHasHiddenAncestor { return }
            if let b = view as? NSButton { words.append(b.title) }
            if let p = view as? NSPopUpButton { words += p.itemTitles }
            if let t = view as? NSTextField { words += [t.stringValue, t.placeholderString ?? ""] }
            view.subviews.forEach(walk)
        }
        walk(inspector.view)
        return words.map { $0.lowercased() }.filter { !$0.isEmpty }
    }

    private func kindKeys(_ id: ModelID) -> Set<String> {
        Set(rig.store.model?.cue(id)?.raw["kind"]?.objectValue?.keys.map { $0 } ?? [])
    }

    /// Flow: inspector of a GoTo cue shows only the target, with no "then GO" box; running the cue
    /// moves the playhead to the target and fires nothing.
    func testFlowInspectorOfAGoToCueShowsOnlyTheTargetAndRunningItMovesThePlayheadAndFiresNothing() async throws {
        let made = await wc.editor.add(.goto)
        let goto = try XCTUnwrap(made)
        await assertEventually { self.wc.cueList.node(goto) != nil }
        await wc.editor.setTarget(of: [goto], to: Self.memo)
        await assertEventually { self.target(goto) == Self.memo.raw }
        await select(goto)
        wc.window?.layoutIfNeeded()
        XCTAssertFalse(inspector.targetField.isHiddenOrHasHiddenAncestor, "the target is shown")
        XCTAssertEqual(kindKeys(goto), ["type", "target"], "the cue holds a target and nothing else")
        let words = inspectorWords()
        XCTAssertFalse(words.contains { $0.contains("then") || $0.contains("fade") }, "\(words)")
        XCTAssertEqual(rig.store.playheads[list], goto, "the playhead stands on the GoTo")
        guard case .success = await rig.store.transport(.start(cue: goto)) else { return XCTFail("start") }
        try await rig.advance(0.3)
        await assertEventually("the playhead moved to the target") { self.rig.store.playheads[self.list] == Self.memo }
        for id in [Self.intro, Self.fade, Self.memo] {
            XCTAssertFalse(
                [.running, .fading].contains(rig.store.cueStates[id]?.state), "nothing fired: \(id)")
        }
    }

    /// Flow: inspector of a Stop cue shows only the target, with no fade-out time or curve; running it
    /// stops the playing target at once.
    func testFlowInspectorOfAStopCueShowsOnlyTheTargetAndRunningItStopsThePlayingTargetAtOnce() async throws {
        let made = await wc.editor.add(.stop)
        let stop = try XCTUnwrap(made)
        await assertEventually { self.wc.cueList.node(stop) != nil }
        await wc.editor.setTarget(of: [stop], to: Self.intro)
        await assertEventually { self.target(stop) == Self.intro.raw }
        await select(stop)
        wc.window?.layoutIfNeeded()
        XCTAssertFalse(inspector.targetField.isHiddenOrHasHiddenAncestor, "the target is shown")
        XCTAssertEqual(kindKeys(stop), ["type", "target"], "the cue holds a target and nothing else")
        let words = inspectorWords()
        XCTAssertFalse(words.contains { $0.contains("fade") || $0.contains("curve") }, "\(words)")
        try await start(Self.intro)
        await assertEventually { self.rig.store.cueStates[Self.intro]?.state == .running }
        guard case .success = await rig.store.transport(.start(cue: stop)) else { return XCTFail("start") }
        try await rig.advance(0.05)
        await assertEventually("the target stopped at once") {
            self.rig.store.cueStates[Self.intro]?.state != .running
        }
        XCTAssertNotEqual(rig.store.cueStates[Self.intro]?.state, .fading)
    }

    func testANewFadeMadeWithAnAudioCueSelectedTargetsItAndOneMadeOnAMemoHasNone() async throws {
        await select(Self.intro)
        let made = await wc.editor.add(.fade)
        let fade = try XCTUnwrap(made)
        await assertEventually { self.wc.cueList.node(fade) != nil }
        XCTAssertEqual(target(fade), Self.intro.raw)
        XCTAssertEqual(cell("target", fade)?.label.stringValue, "1", "the list shows the target's number")
        await select(Self.memo)
        let other = await wc.editor.add(.fade)
        let second = try XCTUnwrap(other)
        await assertEventually { self.wc.cueList.node(second) != nil }
        XCTAssertNil(target(second), "a memo cannot be faded")
    }

    func testDraggingACueOverATargetCellOutlinesItSolidInTheCellAndDashedBesideIt() async throws {
        wc.window?.layoutIfNeeded()
        let list = wc.cueList
        let o = list.outlineView
        let intro = try XCTUnwrap(list.node(Self.intro))
        let fade = try XCTUnwrap(list.node(Self.fade))
        func frame(_ column: String, _ node: CueNode) -> NSRect {
            o.frameOfCell(
                atColumn: o.column(withIdentifier: NSUserInterfaceItemIdentifier(column)), row: o.row(forItem: node))
        }
        let box = frame("target", fade)
        let inCell = try XCTUnwrap(list.targetOutlineFor([intro], at: NSPoint(x: box.midX, y: box.midY)))
        XCTAssertTrue(inCell.node === fade)
        XCTAssertEqual(inCell.kind, .sets, "in the cell the drop sets the target")
        let name = frame("name", fade)
        XCTAssertEqual(
            list.targetOutlineFor([intro], at: NSPoint(x: name.midX, y: name.midY))?.kind, .near,
            "beside it the drop moves the cue")
        let memoBox = frame("target", try XCTUnwrap(list.node(Self.memo)))
        XCTAssertNil(
            list.targetOutlineFor([intro], at: NSPoint(x: memoBox.midX, y: memoBox.midY)),
            "a memo takes no target and cannot be one for an audio cue")
        // Drawn over the cell: accent colour on a plain row, white on a highlighted one, dashed beside it.
        list.showTargetOutline(inCell)
        XCTAssertTrue(list.targetOutline.superview === o)
        XCTAssertEqual(list.targetOutline.frame, box)
        XCTAssertFalse(list.targetOutline.onSelectedRow)
        let white: (NSBitmapImageRep) -> Int = { rep in
            var n = 0
            for x in 0..<rep.pixelsWide {
                for y in 0..<rep.pixelsHigh {
                    guard let c = rep.colorAt(x: x, y: y) else { continue }
                    if c.alphaComponent > 0.9, c.redComponent > 0.95, c.greenComponent > 0.95, c.blueComponent > 0.95 {
                        n += 1
                    }
                }
            }
            return n
        }
        XCTAssertEqual(white(try renderView(list.targetOutline)), 0, "not white on a row that is not highlighted")
        await select(Self.fade)
        list.showTargetOutline(inCell)
        XCTAssertTrue(list.targetOutline.onSelectedRow)
        let solid = white(try renderView(list.targetOutline))
        XCTAssertGreaterThan(solid, 100, "a white line round the cell of the highlighted row")
        list.showTargetOutline((fade, .near))
        let dashed = white(try renderView(list.targetOutline))
        XCTAssertGreaterThan(dashed, 30)
        XCTAssertLessThan(dashed, solid * 3 / 4, "the dashed line has gaps")
        list.showTargetOutline(nil)
        XCTAssertNil(list.targetOutline.superview, "gone when the drag ends")
    }

    func testTheMovePlayheadMenuCommandIsNotTakenByTheCueList() {
        // The list's view controller is in the responder chain: a method of the same name there took
        // the menu-bar command, and the dialog never opened.
        XCTAssertFalse(wc.cueList.responds(to: #selector(AppDelegate.movePlayheadToCue(_:))))
        XCTAssertFalse(wc.cueList.responds(to: #selector(AppDelegate.selectCue(_:))))
        XCTAssertNil(wc.applyCueNumber("3", movePlayhead: true))
    }

    func testMovePlayheadToCueByNumberMovesThePlayhead() async throws {
        XCTAssertNil(wc.applyCueNumber("3", movePlayhead: true), "cue 3 exists")
        await assertEventually { self.rig.store.engineHeads[self.list] == Self.fade }
        XCTAssertNotNil(wc.applyCueNumber("99", movePlayhead: true), "no such cue: the operator is told")
    }

    func testASecondStartOfARunningCueAndAFadeOfAnIdleTargetListNoWarning() async throws {
        await aimFadeAtIntro()
        try await start(Self.intro)
        await assertEventually { self.rig.store.cueStates[Self.intro]?.state == .running }
        try await start(Self.intro)  // already running: ignored
        guard case .success = await rig.store.transport(.hardStop(cue: Self.intro)) else { return XCTFail("stop") }
        try await rig.advance(0.2)
        await assertEventually { self.rig.store.cueStates[Self.intro]?.state != .running }
        try await start(Self.fade)  // its target is not running
        try await rig.advance(0.5)
        await rig.sync()
        XCTAssertEqual(rig.store.runtimeWarnings.map(\.type), [], "neither is a warning the operator sees")
    }

    func testAFadesPreviewButtonIsTheLiveFadePreviewSwitchAndRunsNothing() async throws {
        await aimFadeAtIntro()
        try await start(Self.intro)
        await select(Self.fade)
        await assertEventually { self.rig.store.engineHeads[self.list] == Self.fade }
        inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        wc.window?.layoutIfNeeded()
        XCTAssertFalse(inspector.fadePreviewButton.isHiddenOrHasHiddenAncestor)
        XCTAssertTrue(inspector.fadePreviewButton.isEnabled)
        inspector.fadePreviewButton.performClick(nil)
        await assertEventually("the switch is on") { self.rig.store.document?.liveFadePreview == true }
        try await rig.advance(0.3)
        XCTAssertFalse(
            [.running, .fading].contains(self.rig.store.cueStates[Self.fade]?.state), "the Fade did not run")
        XCTAssertEqual(rig.store.playheads[list], Self.fade, "the playhead did not move on")
    }

    func testAListTimeShowsTwoDecimalsAndTheInspectorKeepsTheMilliseconds() async throws {
        guard case .success = await rig.store.send(command: .setProperty(Self.fade, .duration(1.234))) else {
            return XCTFail("duration")
        }
        await assertEventually { self.cell("duration", Self.fade)?.label.stringValue == "00:01.23" }
        await select(Self.fade)
        inspector.tabView.selectTabViewItem(at: 0)
        XCTAssertEqual(inspector.durationField.stringValue, "00:01.234")
    }

    /// Every time field of the inspector shows milliseconds (a whole second is 00:01.000), in Basics, the Fade's Curve
    /// tab, Time & Loops and the Triggers tab.
    func testEveryTimeFieldInTheInspectorShowsMilliseconds() async throws {
        for (cue, property) in [
            (Self.fade, CueProperty.duration(3)), (Self.fade, .preWait(2)), (Self.fade, .postWait(1)),
            (Self.intro, .preWait(2)),
        ] {
            guard case .success = await rig.store.send(command: .setProperty(cue, property)) else {
                return XCTFail("\(property)")
            }
        }
        func isMillis(_ f: NSTextField, _ what: String, file: StaticString = #filePath, line: UInt = #line) {
            XCTAssertNotNil(
                f.stringValue.range(of: #"^\d\d:\d\d\.\d{3}$"#, options: .regularExpression),
                "\(what) shows \"\(f.stringValue)\"", file: file, line: line)
        }
        await select(Self.fade)
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        await assertEventually("the fade's times") {
            self.inspector.preWaitField.stringValue == "00:02.000"
                && self.inspector.postWaitField.stringValue == "00:01.000"
                && self.inspector.durationField.stringValue == "00:03.000"
        }
        inspector.tabView.selectTabViewItem(withIdentifier: "curve")
        isMillis(inspector.fadeSettings.durationField, "the Fade's Curve duration")
        XCTAssertEqual(inspector.fadeSettings.durationField.stringValue, "00:03.000")
        await select(Self.intro)
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        for (f, what) in [
            (inspector.preWaitField, "pre-wait"), (inspector.postWaitField, "post-wait"),
            (inspector.durationField, "duration"),
        ] {
            isMillis(f, what)
        }
        inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        isMillis(inspector.timeLoops.startField, "start time")
        await assertEventually("the end time") { self.inspector.timeLoops.endField.stringValue.contains(".") }
        isMillis(inspector.timeLoops.endField, "end time")
        inspector.tabView.selectTabViewItem(withIdentifier: "triggers")
        isMillis(inspector.fadeOthersTimeField, "fade others' time")
        isMillis(inspector.duckTimeField, "duck others' time")
    }

    /// A cue whose file is missing: the inspector says why beside the target, and says nothing once it is back.
    func testACueWhoseFileIsMissingSaysWhyBesideTheTarget() async throws {
        await select(Self.intro)
        inspector.tabView.selectTabViewItem(withIdentifier: "basics")
        wc.window?.layoutIfNeeded()
        XCTAssertTrue(inspector.targetNote.isHidden, "a file that is there says nothing")
        guard case .success = await rig.store.send(command: .setProperty(Self.intro, .media("media/not-there.wav")))
        else { return XCTFail("media") }
        try await rig.advance(0.5)
        await assertEventually("the reason shows") { !self.inspector.targetNote.isHidden }
        wc.window?.layoutIfNeeded()
        let note = inspector.targetNote
        XCTAssertEqual(note.stringValue, loc("inspector.target.fileMissing"))
        XCTAssertTrue(note.stringValue.contains("Choose it again"), "the next step shows, not only the reason")
        XCTAssertEqual(note.alphaValue, 1)
        let noteFrame = note.convert(note.bounds, to: nil)
        let path = inspector.targetPath.convert(inspector.targetPath.bounds, to: nil)
        XCTAssertGreaterThanOrEqual(noteFrame.minX, path.maxX - 0.5, "beside the target, after it")
        XCTAssertEqual(noteFrame.midY, path.midY, accuracy: 6, "on its row")
        let wanted = (note.stringValue as NSString).size(withAttributes: [.font: note.font ?? .systemFont(ofSize: 13)])
            .width
        XCTAssertGreaterThanOrEqual(noteFrame.width + 1, wanted, "the whole reason shows")
        XCTAssertTrue(note.toolTip?.contains("not-there.wav") == true, "its tip names the file: \(note.toolTip ?? "")")
        guard case .success = await rig.store.send(command: .setProperty(Self.intro, .media("media/a.wav")))
        else { return XCTFail("media back") }
        await assertEventually("and clears when the file is back") { self.inspector.targetNote.isHidden }
    }

    private func windowFrame(_ v: NSView) -> NSRect { v.convert(v.bounds, to: nil) }

    /// QLab's Basics (ui `inspector.audio.basics`): no Preview button; the colours and Flagged at the top
    /// of the right column; Auto-load, Armed and Skip if disarmed at its foot, with the Notes box filling the
    /// height between and level with them; at the default and the least window alike.
    func testBasicsRightColumnHasNoPreviewAndItsBoxesAtTheFootWithNotesFillingTheHeight() async throws {
        let window = try XCTUnwrap(wc.window)
        for size in [NSSize(width: 1200, height: 800), window.minSize] {
            window.setFrame(NSRect(origin: window.frame.origin, size: size), display: true)
            await select(Self.intro)
            inspector.tabView.selectTabViewItem(withIdentifier: "basics")
            window.contentView?.layoutSubtreeIfNeeded()
            let tab = windowFrame(inspector.tabView)
            let flagged = windowFrame(inspector.flaggedCheck)
            let (auto, armed, skip) = (
                windowFrame(inspector.autoLoadCheck), windowFrame(inspector.armedCheck),
                windowFrame(inspector.skipCheck)
            )
            let notes = windowFrame(try XCTUnwrap(inspector.notesView.enclosingScrollView))
            XCTAssertFalse(
                inspector.tabItems["basics"].map { allButtons(in: $0.view) }?.contains {
                    $0.title == loc("inspector.preview")
                } ?? true, "no Preview button on Basics at \(size)")
            XCTAssertGreaterThan(flagged.minY, auto.maxY - 0.5, "Flagged above the foot boxes at \(size)")
            XCTAssertGreaterThan(auto.minY, armed.maxY - 0.5, "Auto-load, then Armed")
            XCTAssertGreaterThan(armed.minY, skip.maxY - 0.5, "then Skip if disarmed")
            XCTAssertEqual(skip.minX, auto.minX, accuracy: 0.5, "the three line up")
            if size.height > 600 {
                XCTAssertLessThan(skip.minY - tab.minY, 24, "Skip if disarmed is at the tab's foot")
                XCTAssertLessThan(notes.minY - tab.minY, 24, "Notes reaches the tab's foot")
                XCTAssertGreaterThan(notes.height, 100, "Notes fills the height the tab has")
            }
        }
    }

    private func allButtons(in view: NSView?) -> [NSButton] {
        guard let view else { return [] }
        return ((view as? NSButton).map { [$0] } ?? []) + view.subviews.flatMap { allButtons(in: $0) }
    }

    /// QLab's Time & Loops (ui `inspector.audio.time-loops`): the fields and play controls in a left column
    /// from the top, the slice buttons at the foot of that column level with the zoom and preview buttons
    /// under the timeline, the built-in fades under the timeline; at the default and the least window.
    func testTimeLoopsLeftColumnLinesUpAtDefaultAndLeastWidth() async throws {
        let window = try XCTUnwrap(wc.window)
        for size in [NSSize(width: 1200, height: 800), window.minSize] {
            window.setFrame(NSRect(origin: window.frame.origin, size: size), display: true)
            await select(Self.intro)
            inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
            window.contentView?.layoutSubtreeIfNeeded()
            let panel = inspector.timeLoops
            let whole = windowFrame(panel.view)
            let (start, end) = (windowFrame(panel.startField), windowFrame(panel.endField))
            let (del, add) = (windowFrame(panel.deleteSlicesButton), windowFrame(panel.addSliceButton))
            let (zoom, preview) = (windowFrame(panel.zoomInButton), windowFrame(panel.previewButton))
            let wave = windowFrame(panel.waveform)
            let fades = windowFrame(panel.fadeCheck)
            XCTAssertGreaterThan(start.minY, end.maxY - 0.5, "Start above End at \(size)")
            XCTAssertLessThanOrEqual(add.maxX, wave.minX, "the slice buttons stay in the left column at \(size)")
            XCTAssertEqual(del.midY, zoom.midY, accuracy: 4, "level with the zoom buttons")
            XCTAssertEqual(add.midY, preview.midY, accuracy: 4, "and the preview button")
            XCTAssertGreaterThanOrEqual(del.minX, whole.minX - 3)
            XCTAssertLessThanOrEqual(del.maxX, add.minX + 0.5, "Delete and New Slice do not overlap")
            XCTAssertLessThan(fades.maxY, del.minY + 0.5, "the fades are under the buttons row")
            XCTAssertGreaterThanOrEqual(fades.minX, wave.minX - 0.5, "the fades start under the timeline")
            XCTAssertGreaterThan(wave.minY, del.maxY - 0.5, "the timeline is above the buttons row")
            XCTAssertLessThanOrEqual(wave.maxX, whole.maxX + 0.5, "nothing past the panel's right edge")
        }
    }

    /// The tabs are flat and start at the left; at the least window every title is whole, and a bar too narrow for
    /// them scrolls to the chosen one.
    func testInspectorTabsAreFlatAndLeftAlignedAndAtTheLeastWindowEveryTitleIsWholeOrTheBarScrolls() async throws {
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(origin: window.frame.origin, size: window.minSize), display: true)
        await select(Self.intro)
        window.contentView?.layoutSubtreeIfNeeded()
        let bar = inspector.tabBar
        XCTAssertEqual(inspector.tabView.tabViewType, .noTabsNoBorder, "the tab view draws no strip of its own")
        func segmented(_ v: NSView) -> Bool { v is NSSegmentedControl || v.subviews.contains(where: segmented) }
        XCTAssertFalse(segmented(inspector.tabView), "no centred segmented strip")
        XCTAssertEqual(bar.buttons.map(\.title), inspector.tabView.tabViewItems.map(\.label))
        let first = try XCTUnwrap(bar.buttons.first)
        XCTAssertEqual(
            first.convert(first.bounds, to: nil).minX, bar.convert(bar.bounds, to: nil).minX, accuracy: 1,
            "the first tab is at the bar's left edge")
        for b in bar.buttons {
            let title = (b.title as NSString).size(withAttributes: [.font: InspectorTabButton.font]).width
            XCTAssertGreaterThanOrEqual(b.frame.width, title.rounded(.up), "\(b.title) is whole")
        }
        // Each tab can be reached: when the bar is too narrow it scrolls, and the chosen one is in view.
        for b in bar.buttons {
            b.performClick(nil)
            XCTAssertEqual(inspector.tabView.selectedTabViewItem?.identifier as? String, b.tabID)
            XCTAssertTrue(
                bar.scroll.contentView.bounds.insetBy(dx: -0.5, dy: 0).contains(b.frame),
                "\(b.title) is whole in the bar's view")
            XCTAssertTrue(b.isChosen)
        }
        XCTAssertEqual(bar.buttons.filter(\.isChosen).count, 1)
    }

    /// A tab bar narrower than its titles scrolls: the wheel moves it and a chosen tab is brought in.
    func testATabBarNarrowerThanItsTitlesScrollsToTheChosenTab() {
        let bar = InspectorTabBar(frame: NSRect(x: 0, y: 0, width: 200, height: InspectorTabBar.height))
        let tabs = ["Basics", "Triggers", "I/O", "Timing & Loops", "Levels", "Geometry"].map { (id: $0, title: $0) }
        bar.show(tabs, selected: "Basics")
        bar.layoutSubtreeIfNeeded()
        XCTAssertTrue(bar.scrolls, "six titles do not fit in 200 pt")
        let last = bar.buttons[5]
        XCTAssertFalse(bar.scroll.contentView.bounds.contains(last.frame), "the last is out of view at first")
        bar.select("Geometry")
        XCTAssertTrue(bar.scroll.contentView.bounds.insetBy(dx: -0.5, dy: 0).contains(last.frame), "brought in whole")
        XCTAssertEqual(bar.buttons.filter(\.isChosen).map(\.tabID), ["Geometry"])
        bar.select("Basics")
        XCTAssertEqual(bar.scroll.contentView.bounds.minX, 0, accuracy: 0.5, "and back to the start")
    }

    func testAFileTargetIsDrawnAsAPathAndACueWithoutAFileShowsThePlainField() async throws {
        await select(Self.intro)
        inspector.tabView.selectTabViewItem(at: 0)
        wc.window?.layoutIfNeeded()
        XCTAssertFalse(inspector.targetPath.isHiddenOrHasHiddenAncestor, "the path is drawn")
        XCTAssertTrue(inspector.targetField.isHidden)
        XCTAssertEqual(inspector.targetPath.pathItems.last?.title, "a.wav", "ending in the file")
        XCTAssertGreaterThan(inspector.targetPath.pathItems.count, 1, "after its folders")
        XCTAssertNotNil(inspector.targetPath.pathItems.last?.image, "each with its icon")
        inspector.clearTargetButton.performClick(nil)
        await assertEventually { self.inspector.targetPath.isHidden && !self.inspector.targetField.isHidden }
        XCTAssertEqual(inspector.targetField.placeholderString, loc("inspector.target.noFile"))
    }

    /// A long path in a narrow Target row keeps the home folder and the file and gives the middle folders up
    /// for one ellipsis; no folder's name is ever cut in the middle (every title shown is a whole name).
    func testALongTargetPathGivesUpItsMiddleFoldersWholeAndKeepsTheFile() {
        let home = FileManager.default.homeDirectoryForCurrentUser
        let names = ["openLab", ".claude", "worktrees", "integration", "mac", "scenarios", "cue-kind-icons", "media"]
        let url = names.reduce(home) { $0.appendingPathComponent($1) }.appendingPathComponent("a.wav")
        let control = TargetPathControl(frame: NSRect(x: 0, y: 0, width: 420, height: 24))
        control.controlSize = .small
        control.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        control.url = url
        control.setFullItems(InspectorViewController.shownPathItems(control.pathItems, of: url))
        let all = Set(control.pathItems.map(\.title))
        control.layoutSubtreeIfNeeded()
        let titles = control.pathItems.map(\.title)
        XCTAssertEqual(titles.first, home.lastPathComponent, "the home folder starts it")
        XCTAssertEqual(titles.last, "a.wav", "the file ends it")
        XCTAssertTrue(titles.contains("\u{2026}"), "the middle gives way to an ellipsis")
        XCTAssertLessThan(titles.count, all.count)
        XCTAssertTrue(titles.allSatisfy { $0 == "\u{2026}" || all.contains($0) }, "only whole names")
        control.setFullItems(control.pathItems.filter { $0.title != "\u{2026}" })
        control.frame.size.width = 2000
        control.layoutSubtreeIfNeeded()
        XCTAssertFalse(control.pathItems.map(\.title).contains("\u{2026}"), "all of it, given the room")
    }

    /// A folder name longer than the items beside it is cut with an ellipsis, and everything drawn fits the
    /// box, so no name runs under the next separator.
    func testALongFolderNameInTheTargetPathIsCutWithAnEllipsisAndTheItemsFit() {
        let long = "openlab-unit-E36698B0-6FAC-4356-A141-308E7BD2C0A1"
        let url = URL(fileURLWithPath: "/var/folders/\(long)/shows-7DE85DBF-8A4B-4475-BA06-2301A90B1E00/media/o.wav")
        let control = TargetPathControl(frame: NSRect(x: 0, y: 0, width: 640, height: 24))
        control.controlSize = .small
        control.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        control.show(url: url)
        control.layoutSubtreeIfNeeded()
        let titles = control.pathItems.map(\.title)
        XCTAssertEqual(titles.last, "o.wav")
        XCTAssertFalse(titles.contains(long), "the long name is not drawn whole")
        let cut = titles.filter { $0.contains("\u{2026}") && $0 != "\u{2026}" }
        XCTAssertFalse(cut.isEmpty, "a long folder keeps an ellipsis, not a mid-letter cut: \(titles)")
        let used = titles.reduce(CGFloat(0)) { $0 + TargetPathControl.itemWidth($1, font: control.drawnFont) }
        XCTAssertLessThanOrEqual(used, control.bounds.width, "every item fits: \(titles)")
        XCTAssertEqual(control.toolTip, url.path)
    }

    /// No item is squeezed by the control, which would cut a folder's name mid-letter: at every width
    /// each drawn item gets the room its own title takes.
    func testNoItemOfTheTargetPathIsSqueezedMidLetter() throws {
        let url = URL(
            fileURLWithPath: "/var/folders/pz/lnzq3ng96ldd10xcwzg/T/openlab-unit-E36698B0-D2D0914E25/"
                + "shows-DD4698B0-9786E62B99/media/tracks.mov")
        let control = TargetPathControl(frame: NSRect(x: 0, y: 0, width: 640, height: 24))
        control.controlSize = .small
        control.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        control.show(url: url)
        for width in stride(from: CGFloat(300), through: 900, by: 4) {
            control.frame.size.width = width
            control.needsLayout = true
            control.layoutSubtreeIfNeeded()
            let cell = try XCTUnwrap(control.cell as? NSPathCell)
            for item in cell.pathComponentCells {
                let drawn = cell.rect(of: item, withFrame: control.bounds, in: control).width
                XCTAssertGreaterThanOrEqual(
                    drawn, item.cellSize.width - 1, "\(item.stringValue) at \(width): \(control.pathItems.map(\.title))"
                )
            }
        }
    }

    /// A path with room for little more than the file's name (the least window, a warning beside it) shows
    /// the file alone, its name whole when it fits and cut with an ellipsis when not, never mid-letter.
    func testATargetPathWithRoomForTheFileAloneShowsItWholeOrCutWithAnEllipsis() throws {
        let control = TargetPathControl(frame: NSRect(x: 0, y: 0, width: 96, height: 24))
        control.controlSize = .small
        control.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        for (name, whole) in [("clip.mov", true), ("overture-final.wav", false)] {
            control.show(url: URL(fileURLWithPath: "/var/folders/T/media/\(name)"))
            control.layoutSubtreeIfNeeded()
            let titles = control.pathItems.map(\.title)
            let used = titles.reduce(CGFloat(0)) { $0 + TargetPathControl.itemWidth($1, font: control.drawnFont) }
            XCTAssertLessThanOrEqual(used, control.bounds.width, "every item fits: \(titles)")
            let shown = try XCTUnwrap(titles.last)
            XCTAssertEqual(shown == name, whole, "\(titles)")
            if !whole { XCTAssertTrue(shown.contains("\u{2026}") && shown.hasPrefix("ov"), shown) }
            XCTAssertNotNil(control.pathItems.last?.image)
            XCTAssertEqual(control.toolTip, "/var/folders/T/media/\(name)")
        }
        control.frame.size.width = 2000
        control.layoutSubtreeIfNeeded()
        XCTAssertEqual(control.pathItems.map(\.title), ["var", "folders", "T", "media", "overture-final.wav"])
    }

    /// A note in place of a path ("No file") stays dimmed: the cut of long titles leaves a short one's
    /// attributed title alone.
    func testANoteInThePathControlStaysDimmed() throws {
        let control = TargetPathControl(frame: NSRect(x: 0, y: 0, width: 400, height: 24))
        control.showNote(loc("inspector.io.noFile"))
        let item = try XCTUnwrap(control.pathItems.first)
        let colour = item.attributedTitle.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
        XCTAssertEqual(colour, .secondaryLabelColor)
    }

    /// The path is built from the URL's own components and generic icons, so a file on a folder that is not
    /// there (as on a volume that has stopped answering) still shows every folder and the file at once.
    func testATargetPathOnAMissingFolderShowsItsComponentsWithIconsFromNoDisk() {
        let url = URL(fileURLWithPath: "/Volumes/NoSuchShowDisk/Props/media/a.wav")
        let control = TargetPathControl(frame: NSRect(x: 0, y: 0, width: 900, height: 24))
        control.show(url: url)
        control.layoutSubtreeIfNeeded()
        XCTAssertEqual(control.pathItems.map(\.title), ["NoSuchShowDisk", "Props", "media", "a.wav"], "from the drive")
        XCTAssertTrue(control.pathItems.allSatisfy { $0.image != nil }, "each with its icon")
        XCTAssertEqual(control.url, url)
        XCTAssertEqual(control.accessibilityValue() as? String, url.path)
        XCTAssertEqual(control.toolTip, url.path)
        XCTAssertFalse(control.isHidden)
        control.show(url: nil)
        XCTAssertTrue(control.isHidden)
        XCTAssertNil(control.url)
        XCTAssertTrue(control.pathItems.isEmpty)
    }

    func testAFileInTheHomeFolderIsShownFromTheHomeFolderDown() {
        let home = FileManager.default.homeDirectoryForCurrentUser
        let url = home.appendingPathComponent("Shows/media/a.wav")
        let control = NSPathControl()
        control.url = url
        let shown = InspectorViewController.shownPathItems(control.pathItems, of: url)
        XCTAssertEqual(shown.map(\.title).suffix(3), ["Shows", "media", "a.wav"])
        XCTAssertEqual(shown.count, 4, "the home folder, then the rest")
        let outside = URL(fileURLWithPath: "/Volumes/Show/a.wav")
        control.url = outside
        XCTAssertEqual(
            InspectorViewController.shownPathItems(control.pathItems, of: outside).count, control.pathItems.count)
    }

    func testTheContinuePopUpShowsEveryModesWholeTitle() async throws {
        await select(Self.intro)
        inspector.tabView.selectTabViewItem(at: 0)
        wc.window?.layoutIfNeeded()
        let popup = inspector.continuePopup
        for item in popup.itemArray {
            popup.select(item)
            XCTAssertLessThanOrEqual(
                try XCTUnwrap(popup.cell).cellSize.width, popup.frame.width + 0.5, "\(item.title) is cut short")
        }
    }

    func testADraggedSidebarWidthStaysInAWorkspaceThatHasNoFile() async throws {
        // No layout is kept for this window (it has no file): the divider must still stay where it is put.
        let window = try XCTUnwrap(wc.window)
        window.setFrame(NSRect(x: 0, y: 0, width: 1400, height: 800), display: true)
        wc.setVisible(.sidebar, true)
        window.layoutIfNeeded()
        let across = wc.horizontalSplit.bounds.width - wc.horizontalSplit.dividerThickness
        wc.horizontalSplit.setPosition(across - 420, ofDividerAt: 0)
        window.layoutIfNeeded()
        XCTAssertEqual(wc.sidebar.view.frame.width, 420, accuracy: 1, "the drag took")
        XCTAssertEqual(
            try XCTUnwrap(wc.sidebarWidthConstraint?.constant), 420, accuracy: 1, "and is the width it keeps")
        window.setFrame(NSRect(x: 0, y: 0, width: 1300, height: 800), display: true)
        window.layoutIfNeeded()
        XCTAssertEqual(wc.sidebar.view.frame.width, 420, accuracy: 1, "it did not spring back")
    }

    func testTheSidebarsPanicButtonSaysItPanicsEverythingAndHasItsOwnPicture() throws {
        let panic = try XCTUnwrap(wc.sidebar.transportButtons[AX.transportPanic])
        XCTAssertEqual(panic.toolTip, "Panic All")
        let reset = try XCTUnwrap(wc.sidebar.transportButtons[AX.transportReset])
        XCTAssertNotEqual(panic.image?.tiffRepresentation, reset.image?.tiffRepresentation)
    }

    /// The sidebar's Cue Lists tab with its list open, and the row the tree draws for `id`.
    private func openSidebarList() throws -> (SidebarViewController, (ModelID) -> Int?) {
        wc.setVisible(.sidebar, true)
        wc.window?.layoutIfNeeded()
        let side = wc.sidebar
        let disclosure = try XCTUnwrap(
            (side.listTable.view(atColumn: 0, row: 0, makeIfNecessary: true) as? CueListNameCell)?.disclosure)
        disclosure.performClick(nil)
        let rowOf: (ModelID) -> Int? = { id in
            side.listRows.firstIndex { if case .cue(_, let c, _) = $0 { return c == id } else { return false } }
        }
        return (side, rowOf)
    }

    /// S2: the sidebar's Lists tab is open with the main list expanded; a cue selected in the main list is
    /// the selected row of the tree too, and follows a later selection.
    func testACueSelectedInTheMainListIsSelectedInTheSidebarTreeToo() async throws {
        let (side, rowOf) = try openSidebarList()
        wc.cueList.selectAsUser([Self.memo])
        XCTAssertEqual(side.listTable.selectedRow, rowOf(Self.memo))
        XCTAssertEqual(side.listTable.selectedRowIndexes.count, 1)
        wc.cueList.selectAsUser([Self.intro])
        XCTAssertEqual(side.listTable.selectedRow, rowOf(Self.intro))
        // Several selected: the tree falls back to the list's own row, a cue in it is not singled out.
        wc.cueList.selectAsUser([Self.intro, Self.memo])
        XCTAssertEqual(side.listTable.selectedRow, 0)
    }

    /// S3: a cue chosen in the sidebar's tree is selected in the main list and the inspector shows it.
    func testACueChosenInTheSidebarTreeIsSelectedInTheMainListAndShownInTheInspector() async throws {
        let (side, rowOf) = try openSidebarList()
        wc.cueList.selectAsUser([Self.intro])
        XCTAssertEqual(wc.inspector.selection, [Self.intro])
        side.listTable.selectRowIndexes(IndexSet(integer: try XCTUnwrap(rowOf(Self.memo))), byExtendingSelection: false)
        await assertEventually { self.wc.cueList.selectedIDs() == [Self.memo] }
        XCTAssertEqual(wc.inspector.selection, [Self.memo], "the inspector shows the chosen cue, not the old one")
        XCTAssertEqual(side.listTable.selectedRow, rowOf(Self.memo), "and the tree keeps it")
    }

    func testASidebarListOpensToShowItsCuesAndChoosingOneSelectsIt() async throws {
        wc.setVisible(.sidebar, true)
        wc.window?.layoutIfNeeded()
        let side = wc.sidebar
        XCTAssertEqual(side.listTable.numberOfRows, 1, "closed: the list alone")
        let row = try XCTUnwrap(side.listTable.view(atColumn: 0, row: 0, makeIfNecessary: true) as? CueListNameCell)
        XCTAssertFalse(row.disclosure.isHidden)
        row.disclosure.performClick(nil)
        XCTAssertEqual(side.listTable.numberOfRows, 5, "open: the list and its four cues")
        func text(_ r: Int) -> String? {
            (side.listTable.view(atColumn: 0, row: r, makeIfNecessary: true) as? CueListNameCell)?.name.stringValue
        }
        XCTAssertEqual(text(1), "1  intro")
        XCTAssertEqual(text(2), "pad")
        XCTAssertEqual(text(4), "4  note")
        side.listTable.selectRowIndexes(IndexSet(integer: 4), byExtendingSelection: false)
        await assertEventually { self.wc.cueList.selectedIDs() == [Self.memo] }
        // A renamed cue is redrawn while the list is open.
        guard case .success = await rig.store.send(command: .setProperty(Self.memo, .name("interval"))) else {
            return XCTFail("rename")
        }
        await assertEventually { text(4) == "4  interval" }
        let again = try XCTUnwrap(side.listTable.view(atColumn: 0, row: 0, makeIfNecessary: true) as? CueListNameCell)
        again.disclosure.performClick(nil)
        XCTAssertEqual(side.listTable.numberOfRows, 1)
    }

    // MARK: From the comparison with QLab 5

    func testAWaitIsTypedInItsCellOfTheList() async throws {
        wc.window?.layoutIfNeeded()
        XCTAssertTrue(wc.cueList.beginCellEdit(Self.intro, column: "preWait"), "a double-click opens the cell")
        let o = wc.cueList.outlineView
        let box = o.frameOfCell(
            atColumn: o.column(withIdentifier: NSUserInterfaceItemIdentifier("preWait")),
            row: o.row(forItem: wc.cueList.node(Self.intro)))
        XCTAssertTrue(wc.cueList.cellEditor.superview === o)
        XCTAssertTrue(box.intersects(wc.cueList.cellEditor.frame), "the editor is over that cell")
        wc.cueList.cancelCellEdit()
        let taken = await wc.editor.setCell("preWait", of: Self.intro, text: "1.5")
        XCTAssertTrue(taken)
        await assertEventually { self.cell("preWait", Self.intro)?.label.stringValue == "00:01.50" }
        let post = await wc.editor.setCell("postWait", of: Self.intro, text: "2")
        XCTAssertTrue(post)
        await assertEventually { self.cell("postWait", Self.intro)?.label.stringValue == "00:02.00" }
    }

    func testTheContinueCellsMenuSetsTheModeAndAutoFollowShowsTheDurationAsItsPostWait() async throws {
        wc.window?.layoutIfNeeded()
        await assertEventually { self.cell("duration", Self.intro)?.label.stringValue.isEmpty == false }
        let row = wc.cueList.outlineView.row(forItem: wc.cueList.node(Self.intro))
        let menu = try XCTUnwrap(wc.cueList.continueMenu(row: row))
        XCTAssertEqual(menu.items.count, 3)
        XCTAssertEqual(menu.items.filter { $0.state == .on }.map(\.title), [loc("inspector.continue.do_not_continue")])
        let follow = try XCTUnwrap(menu.items.last)
        XCTAssertEqual(follow.title, loc("inspector.continue.auto_follow"))
        _ = follow.target?.perform(follow.action, with: follow)
        await assertEventually {
            self.rig.store.model?.cue(Self.intro)?.raw["continue_mode"]?.stringValue == "auto_follow"
        }
        let length = try XCTUnwrap(cell("duration", Self.intro)?.label.stringValue)
        await assertEventually { self.cell("postWait", Self.intro)?.label.stringValue == length }
        XCTAssertFalse(wc.cueList.beginCellEdit(Self.intro, column: "postWait"), "it is the duration: not typed")
        // The inspector's Post-Wait shows what the list shows, not editable.
        await select(Self.intro)
        inspector.tabView.selectTabViewItem(at: 0)
        await assertEventually { self.inspector.postWaitField.stringValue.hasPrefix(length) }
        XCTAssertNotEqual(length, "00:00.00", "the cue has a length to show")
        XCTAssertFalse(inspector.postWaitField.isEnabled)
        XCTAssertEqual(inspector.continuePopup.indexOfSelectedItem, 2)
        XCTAssertEqual(
            try XCTUnwrap(wc.cueList.continueMenu(row: row)).items.filter { $0.state == .on }.map(\.title),
            [loc("inspector.continue.auto_follow")])
    }

    func testTheSidebarsTabsCountTheListsAndTheActiveCues() async throws {
        wc.setVisible(.sidebar, true)
        let tabs = wc.sidebar.tabs
        XCTAssertEqual(tabs.label(forSegment: 0), "1 Cue List")
        XCTAssertEqual(tabs.label(forSegment: 1), "0 Active Cues")
        try await start(Self.intro)
        await assertEventually { tabs.label(forSegment: 1) == "1 Active Cue" }
    }

    func testNetworkDestinationsAreAddedEditedAndRemovedInTheSettings() async throws {
        let settings = WorkspaceSettingsWindowController(store: rig.store)
        defer { settings.window?.close() }
        await settings.present().value
        settings.tabs.selectTabViewItem(withIdentifier: "network")
        // The show has one destination, which nothing sends to yet; a second is added after it.
        await assertEventually { settings.shownNetwork?.count == 1 }
        // With the caret in a field of the table, as it is after typing there.
        let first = try XCTUnwrap(settings.networkFields.first)
        XCTAssertTrue(try XCTUnwrap(settings.window).makeFirstResponder(first))
        settings.networkAddButton.performClick(nil)
        await assertEventually { settings.shownNetwork?.count == 2 }
        func field(_ key: String) throws -> NSTextField {
            try XCTUnwrap(settings.networkFields.last { $0.identifier?.rawValue == key })
        }
        func stored(_ key: String) -> JSONValue? { rig.store.model?.networkPatches.last?.raw[key] }
        XCTAssertEqual(try field("name").stringValue, "Network 2")
        XCTAssertEqual(try field("port").stringValue, "53000")
        // The address and port of the desk are typed in.
        func type(_ key: String, _ text: String) throws {
            let f = try field(key)
            f.stringValue = text
            settings.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: f))
        }
        try type("host", "10.0.0.20")
        await assertEventually { stored("host")?.stringValue == "10.0.0.20" }
        try type("port", "8000")
        await assertEventually { stored("port")?.doubleValue == 8000 }
        await assertEventually { (try? field("port").stringValue) == "8000" }
        try type("port", "seventy")
        await assertEventually { settings.messageLabel.stringValue == loc("settings.network.badPort") }
        await assertEventually { (try? field("port").stringValue) == "8000" }
        let tcp = try XCTUnwrap(settings.networkTransportPopups.last)
        tcp.selectItem(at: 1)
        _ = tcp.target?.perform(tcp.action, with: tcp)
        await assertEventually { stored("protocol")?.stringValue == "tcp" }
        // A new Network cue sends to the first destination: that one is not removed; the unused one is.
        let made = await wc.editor.add(.network)
        _ = try XCTUnwrap(made)
        try XCTUnwrap(settings.networkDeleteButtons.first).performClick(nil)
        await assertEventually { !settings.messageLabel.stringValue.isEmpty }
        XCTAssertEqual(rig.store.model?.networkPatches.count, 2, "still there")
        try XCTUnwrap(settings.networkDeleteButtons.last).performClick(nil)
        await assertEventually { self.rig.store.model?.networkPatches.count == 1 }
        await assertEventually { settings.shownNetwork?.count == 1 }
        XCTAssertEqual(try field("name").stringValue, "Desk")
    }

    /// A destination's interface is chosen from the Mac's network interfaces (Automatic first), stored
    /// in the show, undone like any edit, and one the Mac lacks stays listed, marked, until changed.
    func testADestinationsInterfaceIsChosenFromTheMacsInterfacesAndKeptInTheShow() async throws {
        let settings = WorkspaceSettingsWindowController(store: rig.store) {
            [NetworkInterface(name: "en0", address: "192.168.1.5"), NetworkInterface(name: "en5", address: "10.0.0.2")]
        }
        defer { settings.window?.close() }
        await settings.present().value
        settings.tabs.selectTabViewItem(withIdentifier: "network")
        await assertEventually { settings.networkInterfacePopups.count == 1 }
        func popup() throws -> NSPopUpButton { try XCTUnwrap(settings.networkInterfacePopups.first) }
        func stored() -> String? { rig.store.model?.networkPatches.first?.raw["interface"]?.stringValue }
        XCTAssertEqual(
            try popup().itemTitles,
            [loc("settings.network.interfaceAutomatic"), "en0 (192.168.1.5)", "en5 (10.0.0.2)"])
        XCTAssertEqual(try popup().indexOfSelectedItem, 0, "a new destination is automatic")
        XCTAssertNil(stored())
        let chooser = try popup()
        chooser.selectItem(at: 2)
        _ = chooser.target?.perform(chooser.action, with: chooser)
        await assertEventually { stored() == "en5" }
        await assertEventually { (try? popup().titleOfSelectedItem) == "en5 (10.0.0.2)" }
        // One undo step: back to automatic.
        _ = await rig.store.undo()
        await assertEventually { stored() == nil }
        await assertEventually { (try? popup().indexOfSelectedItem) == 0 }
        // A show moved from another Mac names an interface this one lacks: kept, marked, never silently dropped.
        guard
            case .success = await rig.store.send(
                command: .setNetworkPatch(
                    try XCTUnwrap(rig.store.model?.networkPatches.first?.id), "interface", .string("en9")))
        else { return XCTFail("interface") }
        await assertEventually {
            (try? popup().titleOfSelectedItem) == String(format: loc("settings.network.interfaceAbsent"), "en9")
        }
        XCTAssertEqual(stored(), "en9")
        // Choosing Automatic clears it.
        let again = try popup()
        again.selectItem(at: 0)
        _ = again.target?.perform(again.action, with: again)
        await assertEventually { stored() == nil }
        // A name the engine refuses leaves the table as it was, with the reason.
        guard
            case .failure = await rig.store.send(
                command: .setNetworkPatch(
                    try XCTUnwrap(rig.store.model?.networkPatches.first?.id), "interface",
                    .string(String(repeating: "e", count: 257))))
        else { return XCTFail("the engine accepted a bad interface name") }
        XCTAssertNil(stored())
    }

    /// The Mac's own interfaces, as the page reads them: each up interface with an IPv4 address once, by name.
    func testTheMacsInterfacesAreListedByNameWithTheirAddress() {
        let found = NetworkInterfaces.current()
        XCTAssertFalse(found.isEmpty)
        XCTAssertEqual(Set(found.map(\.name)).count, found.count, "each name once")
        XCTAssertTrue(found.contains { $0.name == "lo0" && $0.address == "127.0.0.1" }, "\(found)")
        XCTAssertTrue(found.allSatisfy { !$0.address.isEmpty && !$0.name.isEmpty })
    }

    func testTheRowMenusEditItemsSetTheWholeSelectionAndMarkWhatItHas() async throws {
        wc.cueList.selectAsUser([Self.intro, Self.fade])
        await assertEventually { self.wc.cueList.selectedIDs() == [Self.intro, Self.fade] }
        func edit() throws -> NSMenu {
            let menu = NSMenu()
            wc.cueList.prepareRowMenu(menu, row: wc.cueList.outlineView.row(forItem: wc.cueList.node(Self.intro)))
            return try XCTUnwrap(menu.items.last { $0.title == loc("cuelist.menu.edit") }?.submenu)
        }
        func choose(_ title: String, in menu: NSMenu) throws {
            let item = try XCTUnwrap(menu.items.first { $0.title == title })
            XCTAssertTrue(item.isEnabled)
            _ = item.target?.perform(item.action, with: item)
        }
        func raw(_ id: ModelID, _ key: String) -> JSONValue? { rig.store.model?.cue(id)?.raw[key] }
        var menu = try edit()
        XCTAssertEqual(menu.items.first { $0.title == loc("inspector.flagged") }?.state, .off)
        try choose(loc("inspector.flagged"), in: menu)
        await assertEventually { raw(Self.intro, "flagged") == .bool(true) && raw(Self.fade, "flagged") == .bool(true) }
        try choose(loc("inspector.continue.auto_continue"), in: menu)
        await assertEventually {
            [Self.intro, Self.fade].allSatisfy { raw($0, "continue_mode")?.stringValue == "auto_continue" }
        }
        let colours = try XCTUnwrap(menu.items.first { $0.title == loc("inspector.colour") }?.submenu)
        try choose(loc("cue.colour.red"), in: colours)
        await assertEventually { [Self.intro, Self.fade].allSatisfy { raw($0, "color")?.stringValue == "red" } }
        // One cue changed by itself: the menu marks the selection as mixed.
        guard case .success = await rig.store.send(command: .setProperty(Self.fade, .flagged(false))) else {
            return XCTFail("unflag")
        }
        await assertEventually { raw(Self.fade, "flagged") == .bool(false) }
        menu = try edit()
        XCTAssertEqual(menu.items.first { $0.title == loc("inspector.flagged") }?.state, .mixed)
        XCTAssertEqual(menu.items.first { $0.title == loc("inspector.continue.auto_continue") }?.state, .on)
        // Disarm both in one undo step.
        try choose(loc("inspector.armed"), in: menu)
        await assertEventually { [Self.intro, Self.fade].allSatisfy { raw($0, "armed") == .bool(false) } }
        await wc.editor.undo()
        await assertEventually { [Self.intro, Self.fade].allSatisfy { raw($0, "armed") != .bool(false) } }
    }

    func testAnAudioCuesOutputPatchIsChosenOnItsIOTabAndPatchesAreAddedRenamedAndRemovedInSettings() async throws {
        let settings = WorkspaceSettingsWindowController(store: rig.store)
        defer { settings.window?.close() }
        await settings.present().value
        settings.tabs.selectTabViewItem(withIdentifier: "audio")
        XCTAssertEqual(settings.patchNameFields.count, 1)
        XCTAssertFalse(settings.patchRemoveButtons[0].isEnabled, "the only patch stays")
        // With the caret in a name field, as after renaming a patch.
        XCTAssertTrue(try XCTUnwrap(settings.window).makeFirstResponder(settings.patchNameFields[0]))
        settings.patchAddButton.performClick(nil)
        await assertEventually { self.rig.store.model?.patches.count == 2 }
        await assertEventually("the table lists it (\(settings.model.message ?? "no message"))") {
            settings.patchNameFields.count == 2
        }
        await assertEventually { settings.patchNameFields[1].stringValue == "Patch 2" }
        settings.patchNameFields[1].stringValue = "Foldback"
        settings.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: settings.patchNameFields[1]))
        await assertEventually { self.rig.store.model?.patches.last?.raw["name"]?.stringValue == "Foldback" }
        await assertEventually { settings.patchNameFields.map(\.stringValue) == ["Main", "Foldback"] }
        let foldback = try XCTUnwrap(rig.store.model?.patches.last?.id)

        // The cue is sent to it from its I/O tab.
        await select(Self.intro)
        XCTAssertEqual(
            inspector.tabView.tabViewItems.compactMap { $0.identifier as? String },
            ["basics", "triggers", "io", "timeLoops", "levels", "trim", "audioFx"])
        inspector.tabView.selectTabViewItem(withIdentifier: "io")
        wc.window?.layoutIfNeeded()
        let popup = inspector.outputPatchPopup
        XCTAssertFalse(popup.isHiddenOrHasHiddenAncestor)
        await assertEventually { popup.itemTitles == ["Main", "Foldback"] }
        XCTAssertEqual(popup.titleOfSelectedItem, "Main")
        popup.selectItem(at: 1)
        _ = popup.target?.perform(popup.action, with: popup)
        await assertEventually {
            self.rig.store.model?.cue(Self.intro)?.raw["kind"]?["patch"]?.stringValue == foldback.raw
        }
        // A patch a cue plays through is not removed; once the cue is back on Main it is.
        settings.patchRemoveButtons[1].performClick(nil)
        await assertEventually { !settings.messageLabel.stringValue.isEmpty }
        XCTAssertEqual(rig.store.model?.patches.count, 2)
        popup.selectItem(at: 0)
        _ = popup.target?.perform(popup.action, with: popup)
        await assertEventually {
            self.rig.store.model?.cue(Self.intro)?.raw["kind"]?["patch"]?.stringValue != foldback.raw
        }
        settings.patchRemoveButtons[1].performClick(nil)
        await assertEventually { self.rig.store.model?.patches.count == 1 }
        await assertEventually { settings.patchNameFields.count == 1 }
    }

    func testTheToolbarFollowsQLabsOrder() {
        XCTAssertEqual(
            CueToolbarView.kinds.flatMap { $0 },
            [
                .group, .audio, .mic, .video, .text, .fade, .network, .midi, .timecode, .start, .stop, .pause, .load,
                .reset,
                .devamp, .goto, .target, .arm, .disarm, .wait, .memo,
            ])
    }

    func testAnUnnamedWaitReadsItsLengthANetworkCueItsMessageAndADevampItsTarget() async throws {
        func name(_ id: ModelID) -> String? { cell("name", id)?.label.stringValue }
        let made = await wc.editor.add(.wait)
        let wait = try XCTUnwrap(made)
        await assertEventually { name(wait) == "wait 00:05.00" }
        guard case .success = await rig.store.send(command: .setProperty(wait, .duration(2.5))) else {
            return XCTFail("duration")
        }
        await assertEventually("the name follows the length") { name(wait) == "wait 00:02.50" }
        let sent = await wc.editor.add(.network)
        let network = try XCTUnwrap(sent)
        await assertEventually { self.wc.cueList.node(network) != nil }
        guard case .success = await rig.store.send(command: .setProperty(network, .address("/desk/go"))),
            case .success = await rig.store.send(
                command: .setProperty(network, .args([.object(["type": .string("int"), "value": .int(12)])])))
        else { return XCTFail("message") }
        await assertEventually { name(network) == "/desk/go 12" }
        await select(Self.intro)
        let left = await wc.editor.add(.devamp)
        let devamp = try XCTUnwrap(left)
        await assertEventually { name(devamp) == "devamp intro" }
        // A typed name wins, as for every cue.
        guard case .success = await rig.store.send(command: .setProperty(wait, .name("Hold"))) else {
            return XCTFail("name")
        }
        await assertEventually { name(wait) == "Hold" }
    }
}
