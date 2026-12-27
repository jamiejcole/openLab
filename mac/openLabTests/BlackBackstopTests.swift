// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// VID-12: the app's black backstop on the output displays of keep-black stages, which the audience
/// sees while no stage host draws there. The real engine and its stage host run on two virtual
/// displays; the backstop is told where they are (off every screen, so no window covers this Mac's
/// displays), V2 playing the display with the menu bar. The engine killed and relaunched by the app:
/// EngineCrashFlowTests.
@MainActor
final class BlackBackstopTests: XCTestCase {
    /// V2 is marked (`*`) as the display with the menu bar for the stage host too.
    static let displays = "V1:1920x1080,V2:1280x720*"
    static let v1Frame = NSRect(x: -40000, y: -40000, width: 1920, height: 1080)
    static let v2Frame = NSRect(x: -36000, y: -40000, width: 1280, height: 720)
    static let virtual = [
        BackstopDisplay(id: "V1", frame: v1Frame, hasMenuBar: false),
        BackstopDisplay(id: "V2", frame: v2Frame, hasMenuBar: true),
    ]

    private var engine: TestEngine!
    private var app: AppController!
    /// The app's waits (the backstop's second read of the displays).
    private let scheduler = ManualScheduler()
    /// How long the app's black waits for the engine's answer after a question (moved by hand).
    private let standBackLimit = ManualScheduler()

    override func tearDown() async throws {
        app?.closeAllWindows()
        app?.session.stop()
        if let app { XCTAssertTrue(app.backstop.windows.isEmpty, "no workspace, no backstop") }
        app = nil
        engine?.stop()
    }

    // MARK: Which displays are held black

    /// A workspace of keep-black (or not) stages, each with one region on the route of its own id.
    private func model(_ stages: [(String, Bool)]) -> WorkspaceModel {
        WorkspaceModel(
            id: "w", name: "W", settings: .object([:]), patches: [], networkPatches: [],
            routes: stages.map { ModelObject(id: ModelID($0.0), raw: .object(["id": .string($0.0)])) },
            stages: stages.map {
                ModelObject(
                    id: ModelID($0.0),
                    raw: .object([
                        "keep_black": .bool($0.1),
                        "regions": .array([.object(["id": .string($0.0), "route": .string($0.0)])]),
                    ]))
            },
            cueLists: [])
    }

    /// What the engine says of each stage's route (its display choice and state) and of the stage.
    private func outputs(_ mappings: [(String, String?, String?)], panicked: Set<String> = []) -> VideoOutputs {
        VideoOutputs(
            displays: [], video: true,
            routes: mappings.map { stage, display, state in
                RouteEntry(
                    route: ModelID(stage),
                    mapping: display.map { DisplayChoice(display: $0, name: $0, width: 1920, height: 1080) },
                    state: state.map { RouteState(state: $0, display: display, reason: nil) })
            },
            stages: mappings.map { StageEntry(stage: ModelID($0.0), panicked: panicked.contains($0.0)) })
    }

    /// A keep-black stage shown on a connected display is held black, the display with the menu bar
    /// included (#708), whatever the stage host last said of it (it may be gone, failed or not yet
    /// started).
    func testAKeepBlackStageOnAConnectedDisplayIsHeldBlackTheMenuBarsIncluded() {
        let displays = Self.virtual + [BackstopDisplay(id: "V3", frame: .zero, hasMenuBar: false)]
        let m = model([("a", true), ("b", false), ("c", true), ("d", true), ("e", true)])
        let o = outputs([
            ("a", "V1", "failed"), ("b", "V3", "shown"), ("c", "V2", "shown"), ("d", nil, nil), ("e", "GONE", nil),
        ])
        XCTAssertEqual(
            BackstopPlan.covers(workspaces: [(m, o)], displays: displays), ["V1": Self.v1Frame, "V2": Self.v2Frame])
        let gone = outputs([("a", "V1", nil)])
        XCTAssertEqual(BackstopPlan.covers(workspaces: [(m, gone)], displays: displays), ["V1": Self.v1Frame])
        XCTAssertEqual(BackstopPlan.covers(workspaces: [(nil, o)], displays: displays), [:], "no model yet")
        // Taken down by the operator's Esc: held nowhere, the other stage still held.
        XCTAssertEqual(
            BackstopPlan.covers(workspaces: [(m, o)], displays: displays, dismissed: ["c"]), ["V1": Self.v1Frame])
    }

    /// A keep-black stage whose black a panic took down holds nothing until a cue plays on it again
    /// (QLab 5 manual p. 227).
    func testAStageAPanicTookDownIsNotHeldBlack() {
        let m = model([("a", true)])
        let up = outputs([("a", "V1", "shown")])
        XCTAssertEqual(BackstopPlan.covers(workspaces: [(m, up)], displays: Self.virtual), ["V1": Self.v1Frame])
        let down = outputs([("a", "V1", "hidden")], panicked: ["a"])
        XCTAssertEqual(BackstopPlan.covers(workspaces: [(m, down)], displays: Self.virtual), [:])
    }

    /// #813 G4: a keep-black stage split over two routes holds black on each of their displays;
    /// a region on no route holds none.
    func testAStageOverTwoRoutesIsHeldBlackOnBothDisplays() {
        let stage = ModelObject(
            id: "s",
            raw: .object([
                "keep_black": .bool(true),
                "regions": .array([
                    .object(["id": .string("A"), "route": .string("r1")]),
                    .object(["id": .string("B"), "route": .string("r2")]),
                    .object(["id": .string("C")]),
                ]),
            ]))
        let m = WorkspaceModel(
            id: "w", name: "W", settings: .object([:]), patches: [], networkPatches: [],
            routes: [ModelObject(id: "r1", raw: .object([:])), ModelObject(id: "r2", raw: .object([:]))],
            stages: [stage], cueLists: [])
        let o = VideoOutputs(
            displays: [], video: true,
            routes: [
                RouteEntry(
                    route: "r1", mapping: DisplayChoice(display: "V1", name: "V1", width: 1, height: 1), state: nil),
                RouteEntry(
                    route: "r2", mapping: DisplayChoice(display: "V2", name: "V2", width: 1, height: 1), state: nil),
            ],
            stages: [StageEntry(stage: "s")])
        XCTAssertEqual(
            BackstopPlan.covers(workspaces: [(m, o)], displays: Self.virtual),
            ["V1": Self.v1Frame, "V2": Self.v2Frame])
        XCTAssertEqual(BackstopPlan.displays(of: stage, model: m, outputs: o), ["V1", "V2"])
    }

    /// #813 V1b: keep-black ticked again on a stage whose black a panic took down while it was off
    /// holds nothing: the engine says its black is down whatever its keep-black, so the app never
    /// puts a black up only to take it down when the engine's next word comes (a flash).
    func testKeepBlackTickedAfterAPanicWhileOffHoldsNoBlack() {
        let ticked = model([("a", true)])
        let afterPanic = outputs([("a", "V1", "hidden")], panicked: ["a"])
        XCTAssertEqual(BackstopPlan.covers(workspaces: [(ticked, afterPanic)], displays: Self.virtual), [:])
        let armed = outputs([("a", "V1", "hidden")])
        XCTAssertEqual(
            BackstopPlan.covers(workspaces: [(ticked, armed)], displays: Self.virtual), ["V1": Self.v1Frame],
            "with its black up, ticked again: black at once")
        let unticked = model([("a", false)])
        XCTAssertEqual(BackstopPlan.covers(workspaces: [(unticked, armed)], displays: Self.virtual), [:])
    }

    /// Two workspaces whose stages share a display hold one backstop there while either keeps black.
    func testTwoWorkspacesSharingADisplayHoldItBlackWhileEitherKeepsBlack() {
        let o = outputs([("a", "V1", "shown")])
        let on = model([("a", true)])
        let off = model([("a", false)])
        XCTAssertEqual(
            BackstopPlan.covers(workspaces: [(on, o), (on, o)], displays: Self.virtual), ["V1": Self.v1Frame])
        XCTAssertEqual(
            BackstopPlan.covers(workspaces: [(off, o), (on, o)], displays: Self.virtual), ["V1": Self.v1Frame])
        XCTAssertEqual(BackstopPlan.covers(workspaces: [(off, o), (off, o)], displays: Self.virtual), [:])
    }

    /// A route showing only its alignment guides (a see-through window the pointer goes through) on
    /// the menu-bar display leaves the pointer showing there; a route showing a stage's black or
    /// picture on it hides it.
    func testAGuidesOnlyRouteOnTheMenuBarDisplayLeavesThePointerShowing() {
        let guides = outputs([("a", "V1", "guides_only"), ("b", "V2", "guides_only")])
        XCTAssertEqual(
            BlackBackstop.pointerFrames(displays: Self.virtual, backstops: [], outputs: [guides], standingBack: false),
            [], "guides alone hide the pointer nowhere")
        XCTAssertEqual(
            BlackBackstop.coveredFrames(displays: Self.virtual, backstops: [], outputs: [guides], menuBar: true), [],
            "and the engine is not watched for them")
        let black = outputs([("a", "V1", "guides_only"), ("b", "V2", "shown")])
        XCTAssertEqual(
            BlackBackstop.pointerFrames(displays: Self.virtual, backstops: [], outputs: [black], standingBack: false),
            [Self.v2Frame], "a stage's black on the menu-bar display still hides it")
    }

    /// #795 S1: the pointer is hidden over a display a stage covers (shown there: its picture or its
    /// black) or the app holds black, never over another, nor over the display with the menu bar
    /// while the stage there stands back under the app's windows.
    func testThePointerIsHiddenOverEveryDisplayAStageCoversNotOverTheAppStandingBack() {
        let displays =
            Self.virtual + [
                BackstopDisplay(id: "V3", frame: NSRect(x: 0, y: 0, width: 10, height: 10), hasMenuBar: false)
            ]
        let o = outputs([("a", "V1", "shown"), ("b", "V2", "shown"), ("c", "V3", "hidden")])
        XCTAssertEqual(
            BlackBackstop.pointerFrames(displays: displays, backstops: [], outputs: [o], standingBack: false),
            [Self.v1Frame, Self.v2Frame])
        XCTAssertEqual(
            BlackBackstop.pointerFrames(displays: displays, backstops: [], outputs: [o], standingBack: true),
            [Self.v1Frame], "the menu bar's display while the app's question is up")
        XCTAssertEqual(
            BlackBackstop.pointerFrames(displays: displays, backstops: ["V3"], outputs: [], standingBack: false),
            [displays[2].frame], "the app's black between stage hosts")
        XCTAssertEqual(
            BlackBackstop.pointerFrames(displays: displays, backstops: [], outputs: [], standingBack: false), [])
    }

    /// #795 S1: the pointer over a covered display is hidden while the app is active and shown as soon
    /// as it leaves it or the app is not; every hide is matched by one unhide.
    func testThePointerHidesOnlyWhileOverACoveredDisplayWithTheAppActive() {
        let pointer = StagePointer()
        var calls: [String] = []
        var at = NSPoint(x: Self.v1Frame.midX, y: Self.v1Frame.midY)
        var active = true
        pointer.hide = { calls.append("hide") }
        pointer.unhide = { calls.append("unhide") }
        pointer.location = { at }
        pointer.isActive = { active }
        pointer.worksInBackground = { false }
        pointer.frames = [Self.v1Frame]
        XCTAssertEqual(calls, ["hide"], "over the stage, the app active")
        pointer.update()
        XCTAssertEqual(calls, ["hide"], "hidden once")
        at = NSPoint(x: Self.v2Frame.midX, y: Self.v2Frame.midY)
        pointer.update()
        XCTAssertEqual(calls, ["hide", "unhide"], "off the stage")
        at = NSPoint(x: Self.v1Frame.midX, y: Self.v1Frame.midY)
        active = false
        pointer.update()
        XCTAssertEqual(calls, ["hide", "unhide"], "another app active: shown")
        active = true
        pointer.update()
        pointer.frames = []
        XCTAssertEqual(calls, ["hide", "unhide", "hide", "unhide"], "the stage gone: shown")
        XCTAssertFalse(pointer.hidden)
    }

    /// #795 S1: no window asks for mouse-moved events and the app's own events never reach a global
    /// monitor, so the place is read on a timer while the app is active over covered displays: from a
    /// stage onto the app's window on another display shows the pointer; back onto the stage hides
    /// it; the app resigning, no display covered or the pointer going away shows it and stops the timer.
    func testThePointerFollowsItsPlaceOnATimerWhileTheAppIsActiveAndIsNeverLeftHidden() {
        var hides = 0
        var unhides = 0
        var at = NSPoint(x: Self.v1Frame.midX, y: Self.v1Frame.midY)
        var active = true
        var tick: (@MainActor () -> Void)?
        func make() -> StagePointer {
            let pointer = StagePointer()
            pointer.hide = { hides += 1 }
            pointer.unhide = { unhides += 1 }
            pointer.location = { at }
            pointer.isActive = { active }
            pointer.worksInBackground = { false }
            pointer.startPolling = { fire in
                tick = fire
                return { tick = nil }
            }
            return pointer
        }
        var pointer: StagePointer? = make()
        XCTAssertEqual(pointer?.isPolling, false, "nothing covered")
        pointer?.frames = [Self.v1Frame]
        XCTAssertEqual(pointer?.hidden, true, "over the stage, active: hidden")
        XCTAssertEqual(pointer?.isPolling, true)
        at = NSPoint(x: Self.v2Frame.midX, y: Self.v2Frame.midY)  // onto the app's window, no event
        tick?()
        XCTAssertEqual(pointer?.hidden, false, "the poll shows it over the workspace window")
        at = NSPoint(x: Self.v1Frame.midX, y: Self.v1Frame.midY)
        tick?()
        XCTAssertEqual(pointer?.hidden, true, "back onto the stage")
        pointer?.update(appActive: false)
        XCTAssertEqual([pointer?.hidden, pointer?.isPolling], [false, false], "resigned: shown, not polled")
        pointer?.update()
        XCTAssertEqual([pointer?.hidden, pointer?.isPolling], [true, true])
        pointer?.frames = []
        XCTAssertEqual([pointer?.hidden, pointer?.isPolling], [false, false], "no display covered")
        pointer?.frames = [Self.v1Frame]
        XCTAssertEqual(pointer?.hidden, true)
        XCTAssertEqual(hides - unhides, 1, "one hide not yet matched")
        pointer = nil
        XCTAssertEqual(hides, unhides, "gone: the pointer is shown again")
        XCTAssertNil(tick, "and the timer stopped")
    }

    /// #812 S1 (reopened): with another app active (Finder in front) the pointer over a showing stage
    /// is still hidden, and shown when it leaves; the timer runs the whole time a display is covered.
    /// This Mac lets a process set the cursor from the background, which was measured by hand: the
    /// pointer shot over a stage with Finder active showed no arrow once hidden this way, and
    /// `NSCursor.hide` alone showed it.
    func testThePointerOverAStageIsHiddenWhileAnotherAppIsActive() {
        XCTAssertTrue(BackgroundCursor.enabled, "this system lets the app hide the pointer from the background")
        var calls: [String] = []
        var at = NSPoint(x: Self.v1Frame.midX, y: Self.v1Frame.midY)
        let pointer = StagePointer()
        pointer.hide = { calls.append("hide") }
        pointer.unhide = { calls.append("unhide") }
        pointer.location = { at }
        pointer.isActive = { false }  // Finder is the active app
        pointer.worksInBackground = { true }
        var tick: (@MainActor () -> Void)?
        pointer.startPolling = { fire in
            tick = fire
            return { tick = nil }
        }
        pointer.frames = [Self.v1Frame]
        XCTAssertEqual(calls, ["hide"], "over the stage with another app active")
        XCTAssertTrue(pointer.isPolling, "its place is read while the app is in the background")
        at = NSPoint(x: Self.v2Frame.midX, y: Self.v2Frame.midY)
        tick?()
        XCTAssertEqual(calls, ["hide", "unhide"], "off the stage: shown")
        at = NSPoint(x: Self.v1Frame.midX, y: Self.v1Frame.midY)
        pointer.update(appActive: false)
        XCTAssertEqual(calls, ["hide", "unhide", "hide"], "resigning active does not show it over the stage")
        pointer.frames = []
        XCTAssertEqual(calls.last, "unhide")
        XCTAssertFalse(pointer.isPolling)
    }

    /// This Mac's displays as the backstop reads them: ColorSync's UUIDs (the stage host's display
    /// ids), each screen's frame, and the menu bar on the first screen only.
    func testThisMacsDisplaysAreNamedAsTheStageHostNamesThem() throws {
        let screens = NSScreen.screens
        guard !screens.isEmpty else { throw XCTSkip("no screen on this machine") }
        let displays = BlackBackstop.systemDisplays()
        XCTAssertEqual(displays.map(\.frame), screens.map(\.frame))
        XCTAssertEqual(displays.map(\.hasMenuBar), screens.indices.map { $0 == 0 })
        for d in displays {
            XCTAssertNotNil(UUID(uuidString: d.id), d.id)
            XCTAssertEqual(d.id, d.id.uppercased(), "CFUUID text, as the stage host writes it")
        }
    }

    // MARK: The app on the real engine

    /// The app on a real engine with two virtual displays, a new workspace made (its one stage, Stage 1,
    /// on V1) and a second stage added on V2, both keeping black, their black down until a picture
    /// plays; its store and stage ids.
    private func start() async throws -> (WorkspaceStore, ModelID, ModelID) {
        engine = try await TestEngine.start(displays: Self.displays)
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        app = AppController(session: session, scheduler: scheduler)
        app.alerts = ScriptedAlerts()
        app.recentURLs = { [] }
        app.standBackScheduler = standBackLimit
        // The engine watch asks only when a test moves its clock (the hung-engine tests set
        // their own), so a slow machine never takes the engine as silent.
        app.engineWatchScheduler = ManualScheduler()
        app.backstop.readDisplays = { Self.virtual }
        app.backstop.displaysChanged()
        session.start()
        await assertEventually("the app reached the engine") { session.connectionState == .connected }
        await assertEventually("the stage host listed its displays") {
            guard case .success(let ok) = await self.engine.request(.listDisplays),
                case .displays(let list, _)? = ok.data
            else { return false }
            return list.count == 2
        }
        return try await newWorkspace()
    }

    private func newWorkspace() async throws -> (WorkspaceStore, ModelID, ModelID) {
        guard case .success(let doc) = await app.session.newWorkspace() else { throw TestEngineError.refused("new") }
        let session = app.session
        // A new workspace has a route for each connected display (Output 1 on the main one, V2 with
        // the menu bar here, Output 2 on V1) and Stage 1 on Output 1; these tests want only Stage 1's
        // route, put on V1, and a second stage on V2.
        await pushed("the workspace and its routes' displays arrived") {
            guard let store = session.stores[doc], store.model?.stages.count == 1 else { return false }
            return Set(store.videoOutputs.routes.compactMap(\.mapping?.display)) == ["V1", "V2"]
        }
        let store = try XCTUnwrap(session.stores[doc])
        let first = try XCTUnwrap(store.model?.stages.first?.id)
        let kept = try XCTUnwrap(store.route(of: first))
        for route in store.model?.routes.map(\.id) ?? [] where route != kept {
            guard case .success = await store.send(command: .removeRoute(route)) else {
                throw TestEngineError.refused("remove the extra route")
            }
        }
        await pushed("only Stage 1's route is left") { store.model?.routes.count == 1 }
        guard case .success = await store.setStageDisplay(first, display: "V1") else {
            throw TestEngineError.refused("first stage on V1")
        }
        await pushed("Stage 1 is on V1") { store.videoOutputs.routes.compactMap(\.mapping?.display) == ["V1"] }
        let second = ModelID(UUID().uuidString.lowercased())
        guard
            case .success = await store.addStageOnItsOwnRoute(stage: second, name: "Stage 2", width: 1280, height: 720),
            case .success = await store.setStageDisplay(second, display: "V2")
        else { throw TestEngineError.refused("second stage") }
        await pushed("the second stage is on V2") {
            store.videoOutputs.routes.compactMap(\.mapping?.display) == ["V1", "V2"]
        }
        let stages = try XCTUnwrap(store.model?.stages.map(\.id))
        return (store, stages[0], stages[1])
    }

    /// Waits for `condition`, moving the engine's stepped clock on between looks: `video_outputs`
    /// pushes go at most every 100 ms of it.
    private func pushed(
        _ message: String = "never became true", file: StaticString = #filePath, line: UInt = #line,
        _ condition: @MainActor () async -> Bool
    ) async {
        let ok = await eventually {
            if await condition() { return true }
            try? await self.engine.advance(seconds: 0.11)
            return await condition()
        }
        XCTAssertTrue(ok, message, file: file, line: line)
    }

    /// A picture shown on `stage` (the test card): its black is up from then on.
    private func played(_ store: WorkspaceStore, _ stage: ModelID) async {
        let result = await store.client.send { .request(id: $0, .stageTestCard(stage: stage, frame: 1)) }
        guard case .success = result else { return XCTFail("test card refused: \(result)") }
    }

    private func keepBlack(_ store: WorkspaceStore, _ stage: ModelID, _ on: Bool) async {
        let result = await store.send(
            command: .setStage(stage, .object(["type": .string("keep_black"), "value": .bool(on)])))
        guard case .success = result else { return XCTFail("keep-black refused: \(result)") }
    }

    private func state(_ store: WorkspaceStore, _ stage: ModelID) -> String? {
        store.stageState(stage)
    }

    private var v1: NSWindow? { app.backstop.windows["V1"] }

    /// What the operator and audience get from the backstop on V1: up over V1's whole frame, black,
    /// under the stage host's windows and over everything else, never key or main, clicks through.
    private func assertHoldsV1Black(file: StaticString = #filePath, line: UInt = #line) throws {
        let window = try XCTUnwrap(v1, "a backstop on V1", file: file, line: line)
        XCTAssertTrue(window.isVisible, file: file, line: line)
        XCTAssertEqual(window.frame, Self.v1Frame, file: file, line: line)
        XCTAssertEqual(window.level.rawValue, NSWindow.Level.screenSaver.rawValue - 1, file: file, line: line)
        XCTAssertFalse(window.canBecomeKey || window.canBecomeMain || window.isKeyWindow, file: file, line: line)
        // #795: a click on it never reaches an app behind; the first one counts too.
        XCTAssertFalse(window.ignoresMouseEvents, file: file, line: line)
        XCTAssertFalse(window.canHide, "Hide openLab leaves it up", file: file, line: line)
        XCTAssertTrue(window.isExcludedFromWindowsMenu, file: file, line: line)
        XCTAssertTrue(window.styleMask == .borderless, file: file, line: line)
        XCTAssertEqual(
            window.collectionBehavior, [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenAuxiliary],
            file: file, line: line)
        let view = try XCTUnwrap(window.contentView, file: file, line: line)
        XCTAssertTrue(view.acceptsFirstMouse(for: nil), file: file, line: line)
        XCTAssertTrue(view.hitTest(NSPoint(x: view.bounds.midX, y: view.bounds.midY)) === view, file: file, line: line)
        let rep = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds), file: file, line: line)
        view.cacheDisplay(in: view.bounds, to: rep)
        for (x, y) in [(0, 0), (rep.pixelsWide / 2, rep.pixelsHigh / 2), (rep.pixelsWide - 1, rep.pixelsHigh - 1)] {
            let c = try XCTUnwrap(rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), file: file, line: line)
            XCTAssertEqual(
                [c.redComponent, c.greenComponent, c.blueComponent, c.alphaComponent], [0, 0, 0, 1],
                "black at \(x),\(y)", file: file, line: line)
        }
    }

    /// Kills the stage host and waits until a new one draws `stage` on `display` black again,
    /// checking the backstop on `display` stayed up the whole time.
    private func killStageHostAndWaitForBlack(
        _ store: WorkspaceStore, _ stage: ModelID, on display: String, file: StaticString = #filePath,
        line: UInt = #line
    ) async throws {
        let window = try XCTUnwrap(app.backstop.windows[display], file: file, line: line)
        let hosts = stageHostPids(of: engine.pid)
        XCTAssertEqual(hosts.count, 1, "one stage host runs", file: file, line: line)
        let old = try XCTUnwrap(hosts.first, file: file, line: line)
        XCTAssertEqual(kill(old, SIGKILL), 0, file: file, line: line)
        var uncovered = false
        let black: [UInt8] = [0, 0, 0, 255]
        let drawnAgain = await eventually {
            if self.app.backstop.windows[display] !== window || !window.isVisible { uncovered = true }
            try? await self.engine.advance(seconds: 0.11)
            let now = stageHostPids(of: self.engine.pid)
            guard now.count == 1, now != [old], self.state(store, stage) == "shown",
                case .success(let ok) = await self.engine.request(
                    .displayProbe(display: display, points: [[0.5, 0.5]])),
                case .stageProbe(_, let colours)? = ok.data
            else { return false }
            return colours == [black]
        }
        XCTAssertTrue(drawnAgain, "a new stage host draws the stage black again", file: file, line: line)
        XCTAssertFalse(uncovered, "the backstop stayed up the whole time", file: file, line: line)
        XCTAssertTrue(app.backstop.windows[display] === window, file: file, line: line)
    }

    /// Flow 1: a stage keeping black, its stage host killed: the output display shows black,
    /// never the desktop, until the stage is drawn again.
    func testAStageWithKeepBlackOnItsStageHostKilledShowsBlackNeverTheDesktopUntilTheStageIsDrawnAgain()
        async throws
    {
        let (store, stage1, _) = try await start()
        await played(store, stage1)
        await pushed("the stage is up") { self.state(store, stage1) == "shown" && self.v1 != nil }
        try assertHoldsV1Black()
        try await killStageHostAndWaitForBlack(store, stage1, on: "V1")
        try assertHoldsV1Black()
    }

    /// #708 flow: a new workspace, nothing played yet → no display is covered, the app's black
    /// included; its black comes with the first picture played on a stage.
    func testANewWorkspaceWithNothingPlayedCoversNoDisplayUntilItsFirstPicture() async throws {
        let (store, stage1, stage2) = try await start()
        XCTAssertEqual(store.model?.stages.map { $0.raw["keep_black"] }, [.bool(true), .bool(true)])
        await pushed("both stages said hidden") {
            self.state(store, stage1) == "hidden" && self.state(store, stage2) == "hidden"
        }
        await settle()
        XCTAssertTrue(app.backstop.windows.isEmpty, "nothing covered before the first picture")
        await played(store, stage2)
        await pushed("the first picture brings the black") { self.app.backstop.windows["V2"] != nil }
        XCTAssertEqual(Array(app.backstop.windows.keys), ["V2"])
    }

    /// #708 flow: a stage host that crashes or is restarting while a stage is black → the display
    /// stays black (the app's backstop), on the display with the menu bar too, and Esc still takes
    /// it away, with no beep; the app keeps the key window and focus throughout.
    func testAStageHostCrashingWhileTheMenuBarsDisplayIsBlackKeepsItBlackAndEscTakesItAway() async throws {
        let (store, _, stage2) = try await start()
        let wc = try XCTUnwrap(app.controllers[ObjectIdentifier(store)])
        let workspaceWindow = try XCTUnwrap(wc.window)
        let key = NSApp.keyWindow
        let responder = workspaceWindow.firstResponder
        var beeps = 0
        app.beep = { beeps += 1 }
        await played(store, stage2)
        await pushed("the menu bar's display held black") { self.app.backstop.windows["V2"] != nil }
        let window = try XCTUnwrap(app.backstop.windows["V2"])
        XCTAssertEqual(window.frame, Self.v2Frame)
        XCTAssertFalse(window.canBecomeKey || window.canBecomeMain || window.isKeyWindow)
        XCTAssertFalse(window.ignoresMouseEvents, "a click stays with it (#795)")
        try await killStageHostAndWaitForBlack(store, stage2, on: "V2")
        XCTAssertTrue(NSApp.keyWindow === key, "the key window is unchanged")
        XCTAssertTrue(workspaceWindow.firstResponder === responder, "the focus is unchanged")
        // Esc: the app's black goes at once, and the engine takes the stage's down.
        _ = await app.panicAll()
        XCTAssertTrue(app.backstop.windows.isEmpty, "gone at once")
        XCTAssertFalse(window.isVisible)
        await pushed("the engine took the stage's black down") {
            store.videoOutputs.stages.first { $0.stage == stage2 }?.panicked == true
        }
        XCTAssertTrue(app.backstop.windows.isEmpty)
        XCTAssertEqual(beeps, 0, "no beep")
        // The next picture brings the black back.
        await played(store, stage2)
        await pushed("black again after the next picture") { self.app.backstop.windows["V2"] != nil }
    }

    /// #842 V2: Workspace Settings > Video > Output Routing, Guides ticked on an output so they
    /// cover its display, then Esc: the guides go off the display and the box is unticked, as Esc
    /// gets the operator out of a stage elsewhere.
    func testV2EscTurnsOffAGuidesTickedOnAnOutput() async throws {
        let (store, _, _) = try await start()
        let settings = WorkspaceSettingsWindowController(store: store)
        addTeardownBlock { @MainActor in settings.close() }
        await settings.present().value
        let routing = settings.videoRoutingPane
        await pushed("the routes are listed") {
            await routing.refresh()
            return routing.guideChecks.count == 2
        }
        let probe = [[0.5, 0.001]]
        func colour(_ display: String) async -> [UInt8]? {
            guard case .success(let ok) = await engine.request(.displayProbe(display: display, points: probe)),
                case .stageProbe(_, let colours)? = ok.data
            else { return nil }
            return colours.first
        }
        let before = await colour("V1")
        routing.guideChecks[0].performClick(nil)
        await pushed("the guides cover V1") {
            let now = await colour("V1")
            return now != nil && now != before && routing.guideChecks[0].state == .on
        }
        app.beep = {}
        _ = await app.panicAll()
        await pushed("Esc took the guides off V1 and unticked the box") {
            await routing.refresh()
            return await colour("V1") == before && routing.guideChecks[0].state == .off
        }
        XCTAssertEqual(store.videoOutputs.routes.map(\.guides), [false, false])
    }

    /// #842 V2, the user's path: two outputs' Guides ticked, then a real Esc key event through the
    /// app's key handling, first with the settings window key and then with the workspace window
    /// key. The boxes are unticked from what the engine pushes, with no refresh asked for.
    func testV2EscKeyFromEitherWindowUnticksBothGuidesBoxes() async throws {
        let (store, _, _) = try await start()
        let wc = WorkspaceWindowController(store: store)
        let settings = WorkspaceSettingsWindowController(store: store)
        addTeardownBlock { @MainActor in
            settings.close()
            wc.close()
        }
        wc.showWindow(nil)
        await settings.present().value
        let routing = settings.videoRoutingPane
        await pushed("the routes are listed") {
            await routing.refresh()
            return routing.guideChecks.count == 2
        }
        app.beep = {}
        func esc(in window: NSWindow?) throws {
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [],
                    timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window?.windowNumber ?? 0, context: nil, characters: "\u{1B}",
                    charactersIgnoringModifiers: "\u{1B}", isARepeat: false, keyCode: 53))
            _ = app.handleKeyDown(event)
        }
        for window in [settings.window, wc.window] {
            for check in routing.guideChecks { check.performClick(nil) }
            await pushed("both boxes ticked and held by the engine") {
                routing.guideChecks.allSatisfy { $0.state == .on } && store.videoOutputs.routes.allSatisfy(\.guides)
            }
            window?.makeKeyAndOrderFront(nil)
            try esc(in: window)
            await pushed("Esc unticked both boxes") {
                routing.guideChecks.allSatisfy { $0.state == .off }
                    && store.videoOutputs.routes.allSatisfy { !$0.guides }
            }
        }
    }

    /// #708: Esc takes the app's black away even with no engine to hear it (one relaunching).
    func testEscTakesTheAppsBlackAwayWithoutAnEngine() async throws {
        let (store, stage1, _) = try await start()
        await played(store, stage1)
        await pushed { self.v1 != nil }
        // The engine killed (no supervisor here relaunches it): the workspace keeps what it last heard.
        XCTAssertEqual(kill(engine.pid, SIGKILL), 0)
        await assertEventually("the engine gone") { self.app.session.connectionState != .connected }
        XCTAssertNotNil(v1, "kept while the engine is gone")
        app.beep = {}
        _ = await app.panicAll()
        XCTAssertNil(v1, "Esc took it away")
    }

    /// #708: Esc with the engine hung takes the app's black off the display with the menu bar at once,
    /// although the engine (stopped) never answers the panic, and it is not put back while the panic
    /// waits and fails.
    func testEscWithAHungEngineTakesTheAppsBlackAwayAtOnce() async throws {
        let (store, _, stage2) = try await start()
        await played(store, stage2)
        await pushed("the menu bar's display held black") { self.app.backstop.windows["V2"] != nil }
        let pid = engine.pid
        XCTAssertEqual(kill(pid, SIGSTOP), 0)
        defer { kill(pid, SIGCONT) }
        app.beep = {}
        let esc = Task { await self.app.panicAll() }
        await assertEventually("Esc took the app's black down") { self.app.backstop.windows.isEmpty }
        let answer = await esc.value
        if case .success = answer { XCTFail("a stopped engine answered") }
        XCTAssertTrue(app.backstop.windows.isEmpty, "not put back while the engine is hung")
    }

    /// #708 flow: a hung engine while a stage covers the only display: the app's black stands back by
    /// itself (no Esc) and the operator reaches the app. The engine is stopped; the app's watch asks it
    /// each second (its clock moved by hand here): an ask still unanswered at the next stands the
    /// black on the display with the menu bar back under the app's windows. The engine answering
    /// again puts it back over everything. (The stage host's own window: stages.rs.)
    func testAHungEngineWhileAStageCoversTheOnlyDisplayTheAppsBlackStandsBackByItself() async throws {
        let watch = ManualScheduler()
        let (store, _, stage2) = try await start()
        app.engineWatchScheduler = watch
        await played(store, stage2)
        await pushed("the menu bar's display held black") { self.app.backstop.windows["V2"] != nil }
        let window = try XCTUnwrap(app.backstop.windows["V2"])
        XCTAssertEqual(window.level, BlackBackstop.level)
        let pid = engine.pid
        XCTAssertEqual(kill(pid, SIGSTOP), 0)
        var stopped = true
        defer { if stopped { kill(pid, SIGCONT) } }
        for _ in 0..<2 {
            await assertEventually { await watch.waitingCount == 1 }
            await watch.fire()
        }
        await assertEventually("stood back by itself") { window.level == BlackBackstop.standingBackLevel }
        XCTAssertTrue(window.isVisible && app.backstop.windows["V2"] === window, "black, under the app")
        XCTAssertLessThan(window.level.rawValue, NSWindow.Level.normal.rawValue)
        XCTAssertEqual(kill(pid, SIGCONT), 0)
        stopped = false
        var back = false
        for _ in 0..<20 where !back {
            await assertEventually { await watch.waitingCount == 1 }
            await watch.fire()
            back = await eventually { window.level == BlackBackstop.level }
        }
        XCTAssertTrue(back, "the engine answers again: over everything again")
    }

    /// #795 S1: a stage that keeps no black, playing on the only display, hides the pointer there; the
    /// engine hung, the stage host stands back after its silence limit, so the app takes the
    /// pointer back over its windows at the same time, with no backstop of its own up. The engine
    /// answering again hides it again.
    func testAHungEngineWhileAKeepBlackOffStageShowsTheOnlyDisplayTheAppGetsThePointerBack() async throws {
        let watch = ManualScheduler()
        let (store, _, stage2) = try await start()
        app.engineWatchScheduler = watch
        await keepBlack(store, stage2, false)
        await played(store, stage2)
        await pushed("the picture shown, no black of the app's") {
            self.state(store, stage2) == "shown" && self.app.backstop.windows["V2"] == nil
        }
        XCTAssertTrue(app.backstop.pointer.frames.contains(Self.v2Frame), "hidden over the picture")
        let pid = engine.pid
        XCTAssertEqual(kill(pid, SIGSTOP), 0)
        var stopped = true
        defer { if stopped { kill(pid, SIGCONT) } }
        for _ in 0..<2 {
            await assertEventually { await watch.waitingCount == 1 }
            await watch.fire()
        }
        await assertEventually("the pointer is the app's over its display") {
            !self.app.backstop.pointer.frames.contains(Self.v2Frame)
        }
        XCTAssertEqual(kill(pid, SIGCONT), 0)
        stopped = false
        var back = false
        for _ in 0..<20 where !back {
            await assertEventually { await watch.waitingCount == 1 }
            await watch.fire()
            back = await eventually { self.app.backstop.pointer.frames.contains(Self.v2Frame) }
        }
        XCTAssertTrue(back, "the engine answers again: hidden over the picture again")
    }

    /// The menu bar's display covered: a stage of the workspace shows a picture there (the test card)
    /// and the app holds black under it; and a cue that keeps running (a long pre-wait).
    private func coveredWhileACuePlays() async throws -> (WorkspaceStore, ModelID) {
        let (store, _, stage2) = try await start()
        await played(store, stage2)
        await pushed("the menu bar's display covered") { self.app.backstop.windows["V2"] != nil }
        let list = try XCTUnwrap(store.model?.cueLists.first?.id)
        let cue = ModelID("00000000-0000-0000-0000-0000000007a1")
        let memo: JSONValue = .object([
            "id": .string(cue.raw), "number": .null, "name": .string("Wait"), "notes": .string(""),
            "color": .string("none"), "second_color": .string("none"), "flagged": .bool(false),
            "armed": .bool(true), "auto_load": .bool(false), "skip_if_disarmed": .bool(false),
            "pre_wait": .double(600), "post_wait": .double(0), "continue_mode": .string("do_not_continue"),
            "triggers": .object(["hotkey": .null, "hotkey_enabled": .bool(true)]),
            "second_trigger": .string("nothing"), "second_trigger_on_release": .bool(false),
            "fade_and_stop_others": .object([
                "enabled": .bool(false), "scope": .string("peers"), "duration": .double(1),
            ]),
            "duck_others": .object(["enabled": .bool(false), "db": .double(-12), "duration": .double(1)]),
            "kind": .object(["type": .string("memo")]),
        ])
        guard case .success = await store.send(command: .addCue(memo, list: list, parent: nil, index: 0)),
            case .success = await store.transport(.start(cue: cue))
        else { throw TestEngineError.refused("a playing cue") }
        await pushed("the cue plays") { store.cueStates[cue]?.state.isActive == true }
        return (store, cue)
    }

    /// The app's black on the display with the menu bar, whether it stands back now.
    private var menuBarBlackStandsBack: Bool? {
        app.backstop.windows["V2"].map { $0.level == BlackBackstop.standingBackLevel }
    }

    /// #708 flow: Cmd-Q while a cue plays on the only display, then Cancel → the show plays on and the
    /// stage covers again. While the question is up, the stage and the app's black stand back under
    /// the app's windows (the question can be seen); nothing is panicked or stopped.
    func testCmdQWhileACuePlaysOnTheOnlyDisplayThenCancelTheShowPlaysOnAndTheStageCoversAgain() async throws {
        let (store, cue) = try await coveredWhileACuePlays()
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        alerts.quitPlaying = false
        var whenAsked: (asking: Bool, back: Bool?)?
        alerts.onAsk = { whenAsked = (StandBack.shared.isAsking, self.menuBarBlackStandsBack) }
        let quit = await app.prepareToQuit()
        XCTAssertFalse(quit, "cancelled")
        XCTAssertEqual(alerts.log, ["quitPlaying"])
        XCTAssertEqual(whenAsked?.asking, true, "the question stood the stage back")
        XCTAssertEqual(whenAsked?.back, true, "the app's black under the app's windows while asked")
        XCTAssertFalse(StandBack.shared.isAsking)
        await assertEventually("over everything again") { self.menuBarBlackStandsBack == false }
        await settle()
        XCTAssertEqual(store.cueStates[cue]?.state.isActive, true, "the show plays on")
        // The engine heard it: its stage host stood the stage back for the question, then covered.
        let said = await eventuallyLogged([standsBack, coversAgain])
        XCTAssertTrue(said, "the stage host stood back and covered again, in that order")
        XCTAssertEqual(store.videoOutputs.stages.first { $0.stage == stage2Of(store) }?.panicked, false, "no panic")
    }

    private func stage2Of(_ store: WorkspaceStore) -> ModelID? { store.model?.stages.last?.id }

    /// #795 S7: a Video cue playing on a stage on the only display (the stage keeps black, so the
    /// app holds its black under the picture), Cmd-Q → the question for the playing cue shows →
    /// Cancel → the cue plays on with no black frame on the stage. The app's black goes back over
    /// the display only once the stage host's window covers it again (the engine has the stage
    /// host's word for it before it answers the app), never over the picture meanwhile; the stage
    /// window is never taken down, the black never goes, and the picture runs on throughout.
    func testS7AVideoCuePlayingOnAStageCmdQThenCancelPlaysOnWithNoBlackFlash() async throws {
        let (store, _, stage2) = try await start()
        let movie = engine.folder.appendingPathComponent("s7-\(UUID().uuidString).mov")
        try writeTestMedia(movie, seconds: 60)
        let list = try XCTUnwrap(store.model?.cueLists.first?.id)
        let cue = ModelID(UUID().uuidString.lowercased())
        let json = try XCTUnwrap(NewCueKind.video.cueJSON(id: cue, patch: nil, stage: stage2))
        guard case .success = await store.send(command: .addCue(json, list: list, parent: nil, index: 0)),
            case .success = await store.send(command: .setProperty(cue, .media(movie.path)))
        else { throw TestEngineError.refused("a Video cue") }
        await pushed("the movie was read") { store.mediaDurations[cue]?.picture != nil }
        guard case .success = await store.transport(.start(cue: cue)) else { throw TestEngineError.refused("GO") }
        // What the display with the menu bar shows: the movie's frame (nil: black or nothing).
        func frameOnV2() async -> UInt16? {
            guard case .success(let ok) = await engine.request(.displayProbe(display: "V2", points: [[0.5, 0.5]])),
                case .stageProbe(let frame, _)? = ok.data
            else { return nil }
            return frame
        }
        var before: UInt16?
        await pushed("the movie covers the only display, the app's black under it") {
            before = await frameOnV2()
            return store.cueStates[cue]?.state.isActive == true && self.state(store, stage2) == "shown"
                && self.app.backstop.windows["V2"] != nil && before != nil
        }
        let window = try XCTUnwrap(app.backstop.windows["V2"])
        XCTAssertEqual(window.level, BlackBackstop.level, "over everything, under the stage's window")

        let alerts = ScriptedAlerts()
        app.alerts = alerts
        alerts.quitPlaying = false
        var whenAsked: Bool?
        alerts.onAsk = { whenAsked = self.menuBarBlackStandsBack }
        let quit = await app.prepareToQuit()
        XCTAssertFalse(quit, "Cancel")
        XCTAssertEqual(alerts.log, ["quitPlaying"])
        XCTAssertEqual(whenAsked, true, "the question shows over the stage")
        XCTAssertFalse(StandBack.shared.isAsking)
        // The stage host has not covered again yet: raised now, the black would be over the picture.
        XCTAssertEqual(menuBarBlackStandsBack, true, "the app's black waits under the stage's window")
        var takenDown = false
        let rose = await eventually {
            if self.app.backstop.windows["V2"] !== window || !window.isVisible { takenDown = true }
            if self.state(store, stage2) != "shown" { takenDown = true }
            return window.level == BlackBackstop.level
        }
        XCTAssertTrue(rose, "the app's black covers again")
        // It rose only after the stage host said its window covers the display again.
        guard case .success(let ok) = await engine.request(.logTail(max: nil)),
            case .logTail(let entries, _, _)? = ok.data
        else { return XCTFail("log tail") }
        let lines = entries.map(\.message)
        let back = lines.lastIndex { $0.contains(standsBack) }
        let covered = lines.lastIndex { $0.contains(coversAgain) }
        XCTAssertNotNil(back, "\(lines.suffix(20))")
        XCTAssertNotNil(covered, "the stage covered before the app's black rose: \(lines.suffix(20))")
        if let back, let covered { XCTAssertLessThan(back, covered) }
        XCTAssertFalse(takenDown, "the stage's window and the app's black stayed up throughout")
        try await engine.advance(seconds: 0.5)
        let after = await frameOnV2()
        XCTAssertNotNil(after, "the picture plays on")
        if let before, let after { XCTAssertGreaterThan(after, before, "and runs on") }
        XCTAssertEqual(store.cueStates[cue]?.state.isActive, true, "the cue plays on")
        XCTAssertEqual(store.videoOutputs.stages.first { $0.stage == stage2 }?.panicked, false, "no panic")
    }

    /// #795 S7: the stage host hung (stopped here) while a question is up on the only display: after
    /// Cancel the engine can answer the off only once its supervisor kills the stage host, seconds
    /// later. The app's black covers the display again by `standBackLimit` (its clock moved by hand)
    /// without that answer, as it did at once before it waited for the stage, so the app's windows
    /// are not left showing on the stage's display until then. The cue plays on.
    func testAStageHostHungWhileAQuestionIsUpTheAppsBlackCoversAgainByItsLimitAfterCancel() async throws {
        let (store, cue) = try await coveredWhileACuePlays()
        let window = try XCTUnwrap(app.backstop.windows["V2"])
        XCTAssertEqual(window.level, BlackBackstop.level)
        let hosts = stageHostPids(of: engine.pid)
        XCTAssertEqual(hosts.count, 1, "one stage host runs")
        let host = try XCTUnwrap(hosts.first)
        XCTAssertEqual(kill(host, SIGSTOP), 0)
        defer { kill(host, SIGCONT) }
        // Earlier offs' waits (the connection's own) are let go: each was answered.
        await standBackLimit.fire()
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        alerts.quitPlaying = false
        var whenAsked: Bool?
        alerts.onAsk = { whenAsked = self.menuBarBlackStandsBack }
        let quit = await app.prepareToQuit()
        XCTAssertFalse(quit, "Cancel")
        XCTAssertEqual(alerts.log, ["quitPlaying"])
        XCTAssertEqual(whenAsked, true, "the question shows over the stage")
        XCTAssertFalse(StandBack.shared.isAsking)
        await assertEventually("the off's limit is waited for") { await self.standBackLimit.waitingCount == 1 }
        XCTAssertEqual(menuBarBlackStandsBack, true, "no answer: the stage host is stopped")
        XCTAssertEqual(stageHostPids(of: engine.pid), [host], "and not killed yet")
        await standBackLimit.fire()
        await assertEventually("the app's black covers again by its limit") { self.menuBarBlackStandsBack == false }
        XCTAssertEqual(stageHostPids(of: engine.pid), [host], "with no answer from the stage host or its kill")
        XCTAssertTrue(app.backstop.windows["V2"] === window && window.isVisible, "the same black throughout")
        XCTAssertEqual(store.cueStates[cue]?.state.isActive, true, "the show plays on")
    }

    /// #708 flow: a save that fails while a stage covers the only display → the alert is visible over
    /// the picture (the stage and the app's black stand back while it is up) and answering it brings
    /// the cover back.
    func testASaveThatFailsWhileAStageCoversTheOnlyDisplayShowsItsAlertOverThePictureAndAnsweringBringsTheCoverBack()
        async throws
    {
        let (store, cue) = try await coveredWhileACuePlays()
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        app.pickSaveURL = { _, _ in SaveTarget(url: URL(fileURLWithPath: "/nonexistent-openlab-folder/show.openlab")) }
        var whenAsked: (asking: Bool, back: Bool?)?
        alerts.onAsk = { whenAsked = (StandBack.shared.isAsking, self.menuBarBlackStandsBack) }
        let saved = await app.saveWorkspace(store)
        XCTAssertFalse(saved)
        XCTAssertEqual(alerts.errors.count, 1, "\(alerts.errors)")
        XCTAssertEqual(whenAsked?.asking, true)
        XCTAssertEqual(whenAsked?.back, true)
        XCTAssertFalse(StandBack.shared.isAsking)
        await assertEventually("the cover is back") { self.menuBarBlackStandsBack == false }
        XCTAssertEqual(store.cueStates[cue]?.state.isActive, true)
        let said = await eventuallyLogged([standsBack, coversAgain])
        XCTAssertTrue(said, "the stage host stood back for the alert and covered again")
    }

    private let standsBack = "stands back for the app's question"
    private let coversAgain = "covers its display again"

    /// Whether the engine's show log holds lines containing `texts`, in that order, waiting for them
    /// (the stepped engine moved on between looks).
    private func eventuallyLogged(_ texts: [String]) async -> Bool {
        await eventually {
            try? await self.engine.advance(seconds: 0.05)
            guard case .success(let ok) = await self.engine.request(.logTail(max: nil)),
                case .logTail(let entries, _, _)? = ok.data
            else { return false }
            var rest = texts[...]
            for entry in entries where rest.first.map(entry.message.contains) == true { rest = rest.dropFirst() }
            return rest.isEmpty
        }
    }

    /// Flow 3: the backstop covers every display its stage is on, the one with the menu bar too
    /// (#708), never takes the focus, and goes when the stage is removed, keep-black is turned
    /// off, or the workspace closes.
    func testTheBackstopCoversItsStagesDisplayNeverTakesFocusAndGoesWhenItsStageGoes() async throws {
        let (store, stage1, stage2) = try await start()
        let wc = try XCTUnwrap(app.controllers[ObjectIdentifier(store)])
        let workspaceWindow = try XCTUnwrap(wc.window)
        let key = NSApp.keyWindow
        let responder = workspaceWindow.firstResponder

        await played(store, stage2)
        await pushed { self.state(store, stage2) == "shown" && self.app.backstop.windows["V2"] != nil }
        await played(store, stage1)
        await pushed { self.v1 != nil }
        try assertHoldsV1Black()
        XCTAssertEqual(Set(app.backstop.windows.keys), ["V1", "V2"])
        // #795 S2/S3: a click on it stays with it and brings the app forward; the app's own
        // handler is wired.
        XCTAssertNotNil(app.backstop.onClick)
        var clicks = 0
        let wired = app.backstop.onClick
        app.backstop.onClick = { clicks += 1 }
        let clickView = try XCTUnwrap(v1?.contentView)
        let down = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: NSPoint(x: 10, y: 10), modifierFlags: [], timestamp: 0,
                windowNumber: v1?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        clickView.mouseDown(with: down)
        clickView.rightMouseDown(with: down)
        XCTAssertEqual(clicks, 2)
        app.backstop.onClick = wired
        XCTAssertFalse(app.backstop.pointer.frames.isEmpty, "the pointer is hidden over the covered displays")
        XCTAssertTrue(NSApp.keyWindow === key, "the key window is unchanged")
        XCTAssertTrue(workspaceWindow.firstResponder === responder, "the focus is unchanged")

        var window = try XCTUnwrap(v1)
        await keepBlack(store, stage1, false)
        await pushed("keep-black off: gone") { self.v1 == nil }
        XCTAssertFalse(window.isVisible)

        await keepBlack(store, stage1, true)
        await pushed { self.v1 != nil }
        window = try XCTUnwrap(v1)
        guard case .success = await store.send(command: .removeStage(stage1)) else { return XCTFail("remove") }
        await pushed("the stage removed: gone") { self.v1 == nil }
        XCTAssertFalse(window.isVisible)

        guard case .success = await store.undo() else { return XCTFail("undo") }
        // A stage put back has had no picture played on it since: its black is down.
        await played(store, stage1)
        await pushed("the stage back on its display, a picture played: up again") { self.v1 != nil }
        window = try XCTUnwrap(v1)
        let doc = try XCTUnwrap(app.session.doc(of: store))
        guard case .success = await app.session.close(doc: doc, discardChanges: true) else { return XCTFail("close") }
        await pushed("the workspace closed: gone") { self.app.backstop.windows.isEmpty }
        XCTAssertFalse(window.isVisible)
    }

    /// The stage moved to another display, its display unplugged, or the menu bar moved onto it:
    /// the backstop follows its stage's display, over that display's frame, and goes with it.
    func testTheBackstopFollowsItsStagesDisplayAndThisMacsDisplays() async throws {
        let (store, stage1, _) = try await start()
        await played(store, stage1)
        await pushed { self.v1 != nil }

        _ = await store.setStageDisplay(stage1, display: "V2")
        await pushed("moved to the menu bar's display: covered there") {
            Array(self.app.backstop.windows.keys) == ["V2"]
        }
        _ = await store.setStageDisplay(stage1, display: "V1")
        await pushed { self.v1 != nil && self.app.backstop.windows["V2"] == nil }

        app.backstop.readDisplays = { [Self.virtual[1]] }
        app.backstop.displaysChanged()
        XCTAssertTrue(app.backstop.windows.isEmpty, "V1 unplugged: gone")
        let moved = NSRect(x: -30000, y: -40000, width: 1920, height: 1080)
        app.backstop.readDisplays = { [BackstopDisplay(id: "V1", frame: moved, hasMenuBar: false), Self.virtual[1]] }
        app.backstop.displaysChanged()
        XCTAssertEqual(v1?.frame, moved, "plugged back in elsewhere: over its new frame")
        XCTAssertEqual(v1?.isVisible, true)
        app.backstop.readDisplays = {
            [
                BackstopDisplay(id: "V1", frame: moved, hasMenuBar: true),
                BackstopDisplay(id: "V2", frame: Self.v2Frame, hasMenuBar: false),
            ]
        }
        app.backstop.displaysChanged()
        XCTAssertEqual(v1?.frame, moved, "the menu bar moved onto V1: still covered")
    }

    /// The system moves a window whose display went away onto another display, maybe the
    /// operator's, perhaps after the app has read the displays: the second read a moment later puts
    /// the backstop back over its own display, or takes it down if that display is gone.
    func testABackstopTheSystemMovedAfterADisplayChangeGoesBackOrGoes() async throws {
        let (store, stage1, _) = try await start()
        await played(store, stage1)
        await pushed { self.v1 != nil }
        let window = try XCTUnwrap(v1)
        NotificationCenter.default.post(name: NSApplication.didChangeScreenParametersNotification, object: NSApp)
        window.setFrame(Self.v2Frame, display: false)
        await assertEventually { await self.scheduler.waitingCount == 1 }
        await scheduler.fire()
        await assertEventually("back over V1") { window.frame == Self.v1Frame }
        XCTAssertTrue(v1 === window && window.isVisible)

        NotificationCenter.default.post(name: NSApplication.didChangeScreenParametersNotification, object: NSApp)
        app.backstop.readDisplays = { [Self.virtual[1]] }
        window.setFrame(Self.v2Frame, display: false)
        await assertEventually { await self.scheduler.waitingCount == 1 }
        await scheduler.fire()
        await assertEventually("V1 gone: the backstop goes, never over another display") {
            self.app.backstop.windows.isEmpty
        }
        XCTAssertFalse(window.isVisible)
    }

    /// Two workspaces with a stage each on V1: one backstop while either keeps black, gone when the
    /// last turns it off.
    func testTwoWorkspacesOnOneDisplayShareOneBackstop() async throws {
        let (first, a, _) = try await start()
        let (second, b, _) = try await newWorkspace()
        await played(first, a)
        await played(second, b)
        // Both blacks up, not just the first: until the second's is, the first alone holds V1.
        await pushed("both stages' black is up") {
            [(first, a), (second, b)].allSatisfy { store, stage in
                store.videoOutputs.stages.first { $0.stage == stage }?.panicked == false
            } && self.v1 != nil
        }
        let window = try XCTUnwrap(v1)
        await keepBlack(first, a, false)
        await pushed { first.model?.stages.first?.raw["keep_black"] == .bool(false) }
        await settle()
        XCTAssertTrue(v1 === window && window.isVisible, "the other workspace still keeps it black")
        await keepBlack(second, b, false)
        await pushed { self.v1 == nil }
    }

    /// #642 flow: Panic takes every stage to black and closes its window: a keep-black stage's
    /// backstop goes too, so its display shows what it shows with keep-black off. (The stage's own
    /// window going is the engine's: video_cues.rs; the test card used here stays drawn.)
    func testAPanicTakesAKeepBlackStagesBackstopDown() async throws {
        let (store, stage1, _) = try await start()
        await played(store, stage1)
        await pushed("the stage is up") { self.state(store, stage1) == "shown" && self.v1 != nil }
        let window = try XCTUnwrap(v1)
        guard case .success = await store.panic() else { return XCTFail("panic") }
        await pushed("the panic took the backstop down") { self.v1 == nil }
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(store.videoOutputs.stages.first { $0.stage == stage1 }?.panicked, true)
    }
}

// MARK: The desktops behind the stages

/// This Mac's desktop pictures in a test: never the real ones. As macOS does, it keeps a picture for each Space of
/// a display, and gives and sets only those of the Space in front.
final class DesktopStandIn: DesktopSystem, @unchecked Sendable {
    static let two = [display("D1", "Main", "/Pictures/lake.heic"), display("D2", "Projector", "/Pictures/hill.png")]

    static func display(_ id: String, _ name: String, _ path: String) -> DesktopDisplay {
        DesktopDisplay(
            id: id, name: name, picture: DesktopPicture(path: path, scaling: 3, clips: true, fill: [0.1, 0.2, 0.3]))
    }

    private let lock = NSLock()
    private var held: [DesktopDisplay]
    private var broken: [String: DesktopRefusal] = [:]
    private var lostFiles: Set<String> = []
    private var looked: (@Sendable (String) -> Void)?
    private var alias: String?
    private var read: (@Sendable () -> Void)?
    private var timesRead = 0
    private var space = 1
    private var behind: [Int: [DesktopDisplay]] = [:]

    init(_ displays: [DesktopDisplay]) { held = displays }

    var connected: [DesktopDisplay] {
        get { lock.withLock { held } }
        set { lock.withLock { held = newValue } }
    }
    /// What each display answers instead of taking a picture.
    var refusals: [String: DesktopRefusal] {
        get { lock.withLock { broken } }
        set { lock.withLock { broken = newValue } }
    }
    var gone: Set<String> {
        get { lock.withLock { lostFiles } }
        set { lock.withLock { lostFiles = newValue } }
    }
    /// Called as a display is about to be changed.
    var willSet: (@Sendable (String) -> Void)? {
        get { lock.withLock { looked } }
        set { lock.withLock { looked = newValue } }
    }
    /// The name the system has for a black picture, should it not be the file it was given (empty: none).
    var blackName: String? {
        get { lock.withLock { alias } }
        set { lock.withLock { alias = newValue } }
    }
    /// Another Space comes to the front, with `pictures` the first time.
    func go(toSpace next: Int, _ pictures: [DesktopDisplay] = []) {
        lock.withLock {
            behind[space] = held
            held = behind[next] ?? pictures
            space = next
        }
    }
    func file(_ id: String) -> String? { connected.first { $0.id == id }?.picture?.path }
    func isBlack(_ id: String) -> Bool { file(id)?.hasSuffix("/black-desktop.png") == true }

    /// Called as the desktops are about to be read; `reads` counts from when it was given.
    var willRead: (@Sendable () -> Void)? {
        get { lock.withLock { read } }
        set {
            lock.withLock {
                read = newValue
                timesRead = 0
            }
        }
    }
    var reads: Int { lock.withLock { timesRead } }

    func displays() async throws -> [DesktopDisplay] {
        willRead?()
        return lock.withLock {
            timesRead += 1
            return held
        }
    }

    func set(_ picture: DesktopPicture, on display: String, over shownBefore: DesktopPicture?) async throws -> String? {
        willSet?(display)
        if let refusal = refusals[display] { throw refusal }
        if gone.contains(picture.path) { throw DesktopRefusal.missing }
        return try lock.withLock {
            guard let at = held.firstIndex(where: { $0.id == display }) else { throw DesktopRefusal.refused("gone") }
            if held[at].picture != shownBefore { throw DesktopRefusal.changed }
            var shown = picture
            if let alias, picture.path.hasSuffix("/black-desktop.png") { shown.path = alias }
            held[at].picture = shown.path.isEmpty ? nil : shown
            return held[at].picture?.path
        }
    }

    /// The app's own rules over this, with the preferences `defaults` names (nil: some of their own).
    @MainActor func blackout(in folder: URL, defaults: String?) -> DesktopBlackout {
        let defaults = UserDefaults(suiteName: defaults ?? "openlab.desktop-stand-in.\(UUID().uuidString)")
        return DesktopBlackout(system: self, defaults: defaults ?? UserDefaults(), folder: folder)
    }
}

extension AppController {
    /// Tools > the item of `action`, chosen as the menu does it: false while it is greyed.
    @discardableResult
    func chooseDesktops(_ action: Selector) async -> Bool {
        let delegate = AppDelegate()
        delegate.appController = self
        guard let item = MainMenu.make().tools.items.first(where: { $0.action == action }),
            delegate.validateMenuItem(item)
        else { return false }
        _ = delegate.perform(action, with: item)
        await desktopChange?.value
        return true
    }
}

extension BlackBackstopTests {
    private static let blackOut = #selector(AppDelegate.blackOutDesktops(_:))
    private static let restore = #selector(AppDelegate.restoreDesktops(_:))

    /// The app with a new workspace, and this Mac's desktops the stand-in's, their notes in `suite`.
    private func start(_ desktops: DesktopStandIn, suite: String) async throws -> WorkspaceWindowController {
        let (store, _, _) = try await start()
        app.desktop = desktops.blackout(in: engine.folder, defaults: suite)
        app.beep = { XCTFail("beep") }
        let wc = try XCTUnwrap(app.controllers[ObjectIdentifier(store)])
        app.keyWindow = { [weak wc] in wc?.window }
        return wc
    }

    private func newSuite() -> String {
        let suite = "openlab.desktop-tests.\(UUID().uuidString)"
        addTeardownBlock { UserDefaults.standard.removePersistentDomain(forName: suite) }
        return suite
    }

    /// Two displays black, the show untouched; each its own picture back, and the item greys.
    func testBlackOutAndRestore() async throws {
        let desktops = DesktopStandIn(DesktopStandIn.two)
        let wc = try await start(desktops, suite: newSuite())
        let window = try XCTUnwrap(wc.window)
        let (frame, shown) = (window.frame, window.isVisible)
        let (dirty, undo) = (wc.store.document?.dirty, wc.store.document?.undoName)
        let nothingNoted = await app.chooseDesktops(Self.restore)
        XCTAssertFalse(nothingNoted, "greyed with nothing noted")

        let chosen = await app.chooseDesktops(Self.blackOut)
        XCTAssertTrue(chosen)
        XCTAssertTrue(desktops.isBlack("D1") && desktops.isBlack("D2"))
        let file = try XCTUnwrap(desktops.file("D1"))
        let picture = try XCTUnwrap(NSBitmapImageRep(data: Data(contentsOf: URL(fileURLWithPath: file))))
        let colour = try XCTUnwrap(picture.colorAt(x: 128, y: 128)?.usingColorSpace(.deviceRGB))
        XCTAssertEqual([colour.redComponent, colour.greenComponent, colour.blueComponent], [0, 0, 0])
        XCTAssertEqual(window.frame, frame)
        XCTAssertEqual(window.isVisible, shown)

        let back = await app.chooseDesktops(Self.restore)
        XCTAssertTrue(back)
        XCTAssertEqual(desktops.connected, DesktopStandIn.two, "each its own picture, laid on as before")
        let again = await app.chooseDesktops(Self.restore)
        XCTAssertFalse(again, "greyed once done")
        XCTAssertEqual(wc.store.document?.dirty, dirty)
        XCTAssertEqual(wc.store.document?.undoName, undo)
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, "")
    }

    /// The app dies as the third display is about to turn: what it had is stored by then.
    func testTwiceAndAfterARestart() async throws {
        let suite = newSuite()
        let desktops = DesktopStandIn(DesktopStandIn.two)
        _ = try await start(desktops, suite: suite)
        await app.chooseDesktops(Self.blackOut)
        await app.chooseDesktops(Self.blackOut)
        let third = DesktopStandIn.display("D3", "Side", "/Pictures/tree.png")
        desktops.connected.append(third)
        let stored = expectation(description: "noted before it is changed")
        desktops.willSet = { id in
            let notes = DesktopBlackout.read(UserDefaults(suiteName: suite)?.data(forKey: DesktopBlackout.defaultsKey))
            if id == "D3",
                notes.map(\.picture.path) == ["/Pictures/lake.heic", "/Pictures/hill.png", "/Pictures/tree.png"]
            {
                stored.fulfill()
            }
        }
        await app.chooseDesktops(Self.blackOut)
        await fulfillment(of: [stored], timeout: 5)
        desktops.willSet = nil
        XCTAssertTrue(["D1", "D2", "D3"].allSatisfy(desktops.isBlack))

        // The app of the next start, with the projector away: it keeps its note.
        let projector = desktops.connected.remove(at: 1)
        app.desktop = desktops.blackout(in: engine.folder, defaults: suite)
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, [DesktopStandIn.two[0], third])
        desktops.connected.append(projector)
        let on = await app.chooseDesktops(Self.restore)
        XCTAssertTrue(on, "still on for the display that was away")
        XCTAssertEqual(desktops.connected, [DesktopStandIn.two[0], third, DesktopStandIn.two[1]])
        XCTAssertEqual(app.desktop?.canRestore, false)
    }

    /// In Show Mode: a picture whose file is gone, and one chosen by hand since.
    func testWhatCannotBePutBackIsSaid() async throws {
        let desktops = DesktopStandIn(DesktopStandIn.two)
        let wc = try await start(desktops, suite: newSuite())
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        wc.setShowMode(true)
        await assertEventually { wc.store.document?.showMode == true }
        await app.chooseDesktops(Self.blackOut)
        desktops.gone = ["/Pictures/hill.png"]
        let chosen = DesktopStandIn.display("D1", "Main", "/Pictures/chosen.png")
        desktops.connected[0] = chosen
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected[0], chosen, "the picture chosen by hand stays")
        XCTAssertTrue(desktops.isBlack("D2"))
        let said = String(format: loc("desktop.restore.lost"), "Projector")
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, said)
        XCTAssertTrue(wc.store.appNotes.contains { $0.message.contains(said) }, "in the log too")
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertEqual(alerts.log + alerts.errors, [], "nothing asked, nothing modal")
        // Its file back, it can still be put back.
        desktops.gone = []
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected[1], DesktopStandIn.two[1])
        XCTAssertEqual(app.desktop?.canRestore, true, "the note of the picture replaced by hand is kept")
    }

    /// A display that refuses is named and the others are done; one whose answer never came keeps its note.
    /// A black the system knows by another name is still ours.
    func testADisplayThatRefusesIsNamedAndTheOthersAreDone() async throws {
        let desktops = DesktopStandIn(DesktopStandIn.two)
        let wc = try await start(desktops, suite: newSuite())
        desktops.blackName = "/Store/42.png"
        desktops.refusals = ["D1": .refused("no")]
        await app.chooseDesktops(Self.blackOut)
        XCTAssertEqual(desktops.file("D1"), "/Pictures/lake.heic")
        XCTAssertEqual(desktops.file("D2"), "/Store/42.png")
        XCTAssertEqual(
            wc.footer.noticeLabel.stringValue, String(format: loc("desktop.blackOut.failed"), "Main"))
        XCTAssertEqual(app.desktop?.notes.map(\.display), ["D2"])
        desktops.refusals = ["D1": .noAnswer]
        await app.chooseDesktops(Self.blackOut)
        XCTAssertEqual(app.desktop?.notes.map(\.picture.path), ["/Pictures/hill.png", "/Pictures/lake.heic"])
        desktops.refusals = [:]
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, DesktopStandIn.two)
        desktops.blackName = ""
        await app.chooseDesktops(Self.blackOut)
        await app.chooseDesktops(Self.blackOut)
        XCTAssertEqual(desktops.connected.map(\.picture), [nil, nil])
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, DesktopStandIn.two)
        // No black picture can be made: nothing is changed.
        app.desktop = desktops.blackout(in: URL(fileURLWithPath: "/dev/null/none"), defaults: newSuite())
        await app.chooseDesktops(Self.blackOut)
        XCTAssertEqual(desktops.connected, DesktopStandIn.two)
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, loc("desktop.noAnswer"))
    }

    static let secondSpace = [
        DesktopStandIn.display("D1", "Main", "/Pictures/sea.heic"),
        DesktopStandIn.display("D2", "Projector", "/Pictures/dune.png"),
    ]

    /// Black on Space 1 only: Put Back on Space 2 changes nothing there and says where to go; on Space 1 it works.
    func testPutBackOnAnotherSpaceKeepsTheNotesOfTheBlackOne() async throws {
        let desktops = DesktopStandIn(DesktopStandIn.two)
        let suite = newSuite()
        let wc = try await start(desktops, suite: suite)
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        wc.setShowMode(true)
        await assertEventually { wc.store.document?.showMode == true }
        await app.chooseDesktops(Self.blackOut)
        desktops.go(toSpace: 2, Self.secondSpace)
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, Self.secondSpace, "left alone")
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, loc("desktop.restore.noneBlack"))
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertEqual(alerts.log + alerts.errors, [], "nothing asked, nothing modal")

        app.desktop = desktops.blackout(in: engine.folder, defaults: suite)
        desktops.go(toSpace: 1)
        let on = await app.chooseDesktops(Self.restore)
        XCTAssertTrue(on, "still on for the other Space, after a restart too")
        XCTAssertEqual(desktops.connected, DesktopStandIn.two)
        desktops.go(toSpace: 2)
        XCTAssertEqual(desktops.connected, Self.secondSpace)
        XCTAssertEqual(app.desktop?.canRestore, false)
    }

    /// Two Spaces black, the app started anew, both put back in the order they were blacked: which note is which
    /// Space's cannot be told, so the pictures may be swapped, but none is lost and none stays black. Also when
    /// the system has names of its own for the black picture, one for each Space.
    func testTwoBlackSpacesAreBothPutBack() async throws {
        for named in [false, true] {
            let suite = newSuite()
            let desktops = DesktopStandIn(DesktopStandIn.two)
            if app == nil { _ = try await start(desktops, suite: suite) }
            app.desktop = desktops.blackout(in: engine.folder, defaults: suite)
            if named { desktops.blackName = "/Store/1.png" }
            await app.chooseDesktops(Self.blackOut)
            desktops.go(toSpace: 2, Self.secondSpace)
            if named { desktops.blackName = "/Store/2.png" }
            await app.chooseDesktops(Self.blackOut)
            await app.chooseDesktops(Self.blackOut)
            app.desktop = desktops.blackout(in: engine.folder, defaults: suite)
            desktops.go(toSpace: 1)
            await app.chooseDesktops(Self.restore)
            let first = desktops.connected
            desktops.go(toSpace: 2)
            let on = await app.chooseDesktops(Self.restore)
            XCTAssertTrue(on, "a note is left for the second Space")
            for at in 0...1 {
                XCTAssertEqual(
                    Set([first[at], desktops.connected[at]].map { $0.picture?.path }),
                    Set([DesktopStandIn.two[at], Self.secondSpace[at]].map { $0.picture?.path }))
            }
            XCTAssertEqual(app.desktop?.canRestore, false)
        }
    }

    /// The same picture on three Spaces, as is usual: noted once and counted, so each gets it back. Also when the
    /// system has a name of its own for the black of each, and with a refused blackout that must not count.
    func testOnePictureOnThreeSpacesIsPutBackOnEach() async throws {
        for named in [false, true] {
            let suite = newSuite()
            let desktops = DesktopStandIn(DesktopStandIn.two)
            if app == nil { _ = try await start(desktops, suite: suite) }
            app.desktop = desktops.blackout(in: engine.folder, defaults: suite)
            for space in 1...3 {
                desktops.go(toSpace: space, DesktopStandIn.two)
                if named { desktops.blackName = "/Store/\(space).png" }
                desktops.refusals = ["D1": .refused("no")]
                await app.chooseDesktops(Self.blackOut)
                desktops.refusals = [:]
                await app.chooseDesktops(Self.blackOut)
                await app.chooseDesktops(Self.blackOut)
            }
            XCTAssertEqual(app.desktop?.notes.count, 2)
            app.desktop = desktops.blackout(in: engine.folder, defaults: suite)
            for space in 1...3 {
                desktops.go(toSpace: space)
                let on = await app.chooseDesktops(Self.restore)
                XCTAssertTrue(on, "Space \(space)")
                XCTAssertEqual(desktops.connected, DesktopStandIn.two, "Space \(space)")
            }
            XCTAssertEqual(app.desktop?.canRestore, false, "grey after the last one")
        }
    }

    /// Another Space comes to the front after the desktops were read and before one is set: that Space's own picture
    /// is not written over by Put Back, and is noted before it is turned black.
    func testASwipeToAnotherSpaceDuringAChangeLosesNoPicture() async throws {
        let desktops = DesktopStandIn(DesktopStandIn.two)
        let wc = try await start(desktops, suite: newSuite())
        desktops.go(toSpace: 2, Self.secondSpace)
        desktops.go(toSpace: 1)
        /// The Space to come to the front as a display is about to be changed, the next time only.
        func swipe(to space: Int) {
            desktops.willSet = { [unowned desktops] _ in
                desktops.willSet = nil
                desktops.go(toSpace: space)
            }
        }
        await app.chooseDesktops(Self.blackOut)
        swipe(to: 2)
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, Self.secondSpace, "left alone")
        XCTAssertEqual(app.desktop?.notes.map(\.count), [1, 1], "nothing used up")
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, "", "nothing left to do here, so nothing said")
        desktops.go(toSpace: 1)
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, DesktopStandIn.two)
        XCTAssertEqual(app.desktop?.canRestore, false)

        swipe(to: 2)
        await app.chooseDesktops(Self.blackOut)
        XCTAssertTrue(desktops.isBlack("D1") && desktops.isBlack("D2"), "the Space in front, read anew")
        XCTAssertEqual(app.desktop?.notes.map(\.picture), Self.secondSpace.map(\.picture))
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, Self.secondSpace)
        desktops.go(toSpace: 1)
        XCTAssertEqual(desktops.connected, DesktopStandIn.two)
        XCTAssertEqual(app.desktop?.canRestore, false)
    }

    /// Spaces that never hold still: given up after a few readings with nothing changed, no note used up or pushed
    /// out, and the footer says to choose the item again.
    func testDesktopsThatKeepChangingAreLeftAloneAndNamed() async throws {
        let desktops = DesktopStandIn([DesktopStandIn.two[0]])
        let wc = try await start(desktops, suite: newSuite())
        for at in 0..<DesktopBlackout.mostNotes {
            desktops.connected = [DesktopStandIn.display("D1", "Main", "/n\(at)")]
            await app.chooseDesktops(Self.blackOut)
        }
        let black = desktops.connected
        let notes = app.desktop?.notes
        desktops.go(toSpace: 2, [Self.secondSpace[0]])
        let said = String(format: loc("desktop.changed"), "Main")
        /// As a display is about to be changed, `other` shows; as it is read again, `first` does.
        func flicker(_ first: [DesktopDisplay], _ other: [DesktopDisplay]) {
            desktops.connected = first
            desktops.willSet = { [unowned desktops] _ in desktops.connected = other }
            desktops.willRead = { [unowned desktops] in desktops.connected = first }
        }
        flicker([Self.secondSpace[0]], [DesktopStandIn.two[0]])
        await app.chooseDesktops(Self.blackOut)
        XCTAssertEqual(desktops.connected, [DesktopStandIn.two[0]])
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, said)
        XCTAssertEqual(app.desktop?.notes, notes)
        XCTAssertEqual(desktops.reads, DesktopBlackout.mostReads)
        flicker(black, [DesktopStandIn.two[0]])
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.connected, [DesktopStandIn.two[0]])
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, said)
        XCTAssertEqual(app.desktop?.notes, notes)
    }

    /// The process that sets a picture looks at the desktop first, and sets nothing when another shows.
    func testTheHelperSetsNothingOverAPictureTheAppDidNotRead() throws {
        let read = DesktopPicture(path: "/a", scaling: 3, clips: true, fill: [0.1, 0.2, 0.3])
        var near = read
        near.fill = [0.1, 0.2, 0.3 + 1e-9]
        var laidOtherwise = read
        laidOtherwise.scaling = 1
        for (over, now, sets) in [
            (read, read, true), (read, near, true), (nil, nil, true), (read, laidOtherwise, false),
            (read, DesktopPicture(path: "/b"), false), (read, nil, false), (nil, read, false),
        ] as [(DesktopPicture?, DesktopPicture?, Bool)] {
            var steps: [String] = []
            let answer = DesktopHelper.lay(
                over: over,
                showing: {
                    steps.append("look")
                    return now
                }, set: { steps.append("set") })
            XCTAssertEqual(steps, sets ? ["look", "set", "look"] : ["look"])
            let sent = try JSONDecoder().decode(DesktopHelper.Answer.self, from: JSONEncoder().encode(answer))
            if sets {
                XCTAssertEqual(try sent.outcome(), now?.path)
            } else {
                XCTAssertThrowsError(try sent.outcome()) { XCTAssertEqual($0 as? DesktopRefusal, .changed) }
            }
        }
    }

    /// The newest note's file is gone: the older one is used, and the note kept until its file is back.
    func testAMissingFileDoesNotHoldUpAnOlderNote() async throws {
        let desktops = DesktopStandIn(DesktopStandIn.two)
        let wc = try await start(desktops, suite: newSuite())
        await app.chooseDesktops(Self.blackOut)
        desktops.go(toSpace: 2, Self.secondSpace)
        await app.chooseDesktops(Self.blackOut)
        desktops.gone = ["/Pictures/sea.heic"]
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.file("D1"), "/Pictures/lake.heic")
        XCTAssertEqual(desktops.file("D2"), "/Pictures/dune.png")
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, "", "nothing is black here")
        desktops.go(toSpace: 1)
        await app.chooseDesktops(Self.restore)
        XCTAssertTrue(desktops.isBlack("D1"))
        XCTAssertEqual(desktops.file("D2"), "/Pictures/hill.png")
        XCTAssertEqual(
            wc.footer.noticeLabel.stringValue, String(format: loc("desktop.restore.lost"), "Main"))
        desktops.gone = []
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(desktops.file("D1"), "/Pictures/sea.heic")
    }

    /// A desktop black with nothing noted for it (its note was given up) is named, and the others are done.
    func testABlackDesktopWithNoNoteIsNamed() async throws {
        let desktops = DesktopStandIn(DesktopStandIn.two)
        let wc = try await start(desktops, suite: newSuite())
        await app.chooseDesktops(Self.blackOut)
        let black = try XCTUnwrap(desktops.connected[0].picture)
        desktops.connected.append(DesktopDisplay(id: "D3", name: "Side", picture: black))
        await app.chooseDesktops(Self.restore)
        XCTAssertEqual(Array(desktops.connected.prefix(2)), DesktopStandIn.two)
        XCTAssertEqual(
            wc.footer.noticeLabel.stringValue, String(format: loc("desktop.restore.noNote"), "Side"))
    }

    /// The same display and picture has one note, the newest, and its count is bounded; the number of notes is bounded, the oldest go.
    func testOnePictureOfADisplayIsNotedOnceAndTheOldestNotesGoFirst() async throws {
        let desktops = DesktopStandIn([DesktopStandIn.two[0]])
        _ = try await start(desktops, suite: newSuite())
        func show(_ path: String) async {
            desktops.connected = [DesktopStandIn.display("D1", "Main", path)]
            await app.chooseDesktops(Self.blackOut)
        }
        for path in ["/a", "/b", "/a"] { await show(path) }
        XCTAssertEqual(app.desktop?.notes.map(\.picture.path), ["/b", "/a"])
        XCTAssertEqual(app.desktop?.notes.map(\.count), [1, 2])
        for _ in 0..<DesktopBlackout.mostSpaces { await show("/a") }
        XCTAssertEqual(app.desktop?.notes.last?.count, DesktopBlackout.mostSpaces)
        for at in 0..<DesktopBlackout.mostNotes { await show("/n\(at)") }
        XCTAssertEqual(app.desktop?.notes.count, DesktopBlackout.mostNotes)
        XCTAssertEqual(app.desktop?.notes.first?.picture.path, "/n0")
    }

    /// Stored notes that something else wrote, or damaged: read as far as they make sense, and bounded.
    func testDamagedNotesAreDroppedAndTheirNumberIsBounded() throws {
        XCTAssertEqual(DesktopBlackout.read(Data("{".utf8)), [])
        XCTAssertEqual(DesktopBlackout.read(Data(count: DesktopBlackout.mostBytes + 1)), [])
        let good: [String: Any] = ["display": "A", "picture": ["path": "/a.png", "scaling": 99, "fill": [2.0]]]
        let bad: [Any] = [
            7, ["display": 3], ["display": "", "picture": ["path": "/a"]], ["display": "B", "picture": ["path": "a"]],
            ["display": "C", "picture": ["path": "/" + String(repeating: "x", count: 5000)]], good, good,
        ]
        let read = DesktopBlackout.read(try JSONSerialization.data(withJSONObject: bad))
        XCTAssertEqual(read, [DesktopNote(display: "A", picture: DesktopPicture(path: "/a.png"))])
        for count in [0, -1, DesktopBlackout.mostSpaces + 1, Int.max] {
            let note: [String: Any] = ["display": "A", "picture": ["path": "/a.png"], "count": count]
            let read = DesktopBlackout.read(try JSONSerialization.data(withJSONObject: [note]))
            XCTAssertEqual(read.map { $0.count ?? 1 }, [1], "\(count)")
        }
        let many = (0..<5000).map { ["display": "D\($0)", "picture": ["path": "/p"]] as [String: Any] }
        let kept = DesktopBlackout.read(try JSONSerialization.data(withJSONObject: many))
        XCTAssertEqual(kept.count, DesktopBlackout.mostNotes)
        XCTAssertEqual(kept.last?.display, "D4999")
    }

    /// The real pictures, only read: by a process of its own, for every screen this Mac has. The app under test is
    /// given no way to change them.
    func testTheRealDesktopsAreReadByAProcessOfTheirOwnAndNoTestCanChangeThem() async throws {
        let displays = try await DesktopHelper().displays()
        XCTAssertEqual(displays.map(\.id), BlackBackstop.systemDisplays().map(\.id))
        XCTAssertTrue(displays.allSatisfy { !$0.name.isEmpty })
        let answer = try await DesktopHelper.read()
        XCTAssertEqual(
            answer.policy, NSApplication.ActivationPolicy.prohibited.rawValue, "never in the Dock, never in front")
        XCTAssertNil(AppLaunch.live.desktop)
        _ = try await start()
        let chosen = await app.chooseDesktops(Self.blackOut)
        XCTAssertFalse(chosen, "greyed where there is no stand-in")
    }
}
