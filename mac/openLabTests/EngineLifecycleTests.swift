// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import XCTest

@testable import openLab

/// Waits return at once: the supervisor's SIGTERM / SIGKILL grace periods take no real time.
struct ImmediateScheduler: openLab.Scheduler {
    func sleep(seconds: Double) async throws { await Task.yield() }
}

/// `engine.json` and the process table, scripted.
@MainActor
final class ScriptedProcesses: EngineProcesses {
    var info: Result<EngineConnectionInfo, EngineConnectionInfo.LoadError> = .failure(.missing)
    var alive: Set<Int32> = []
    /// Which signals end a process.
    var diesOn: Set<String> = ["terminate", "kill"]
    private(set) var signals: [(pid: Int32, signal: EngineSignal)] = []
    private(set) var spawns = 0
    var spawnError: EngineSpawnError?
    /// What a spawn does (default: nothing comes up).
    var onSpawn: (() -> Int32)?

    func readInfo() -> Result<EngineConnectionInfo, EngineConnectionInfo.LoadError> { info }
    func isEngine(_ pid: Int32) -> Bool { alive.contains(pid) }

    func signal(_ pid: Int32, _ signal: EngineSignal) {
        signals.append((pid, signal))
        if diesOn.contains(signal == .terminate ? "terminate" : "kill") { alive.remove(pid) }
    }

    func spawnEngine() throws -> Int32 {
        spawns += 1
        if let spawnError { throw spawnError }
        return onSpawn?() ?? 0
    }
}

@MainActor
final class RecordingPresenter: EngineAlarmPresenting {
    private(set) var shown: [(title: String, message: String)] = []
    private(set) var kinds: [EngineAlertKind] = []
    private(set) var detail = ""
    private(set) var restore: (() -> Void)?
    private(set) var isVisible = false

    func show(title: String, message: String, kind: EngineAlertKind) {
        shown.append((title, message))
        kinds.append(kind)
        isVisible = true
    }
    func setDetail(_ text: String) { detail = text }
    func setRestoreAction(_ action: (() -> Void)?) { restore = action }
    func dismiss() { isVisible = false }
}

/// The supervisor's policy: the process table and engine.json are scripted (`ScriptedProcesses`),
/// the engine's socket is the wire stub (no cue model; EngineClientTests.swift). The real engine's
/// crash, respawn and reattach run in EngineCrashFlowTests.
@MainActor
final class EngineSupervisorTests: XCTestCase {
    private let scheduler = ManualScheduler()
    private let handshakeScheduler = ManualScheduler()
    private var engine: StubEngine!
    /// The pid the scripted process table gives the stub's engine.
    private let enginePid: Int32 = 100
    private var engineInfo: EngineConnectionInfo {
        EngineConnectionInfo(port: engine.port, token: engine.token, pid: enginePid)
    }
    /// engine.json naming an engine whose port nobody answers on.
    private var deadPort: UInt16 = 0
    private var processes: ScriptedProcesses!
    private var session: EngineSession!
    private var supervisor: EngineSupervisor!
    private var alarms: [EngineSupervisor.Alarm] = []
    private var subs: [AnyCancellable] = []
    private var clock = 0.0

    override func setUp() async throws {
        engine = try await StubEngine.start()
        deadPort = try StubEngine.closedPort()
        processes = ScriptedProcesses()
        let processes = processes!
        session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { processes.readInfo() }, scheduler: scheduler,
            handshakeScheduler: handshakeScheduler)
        supervisor = EngineSupervisor(
            processes: processes, session: session, scheduler: ImmediateScheduler(), now: { [unowned self] in clock })
        subs.append(supervisor.alarms.sink { [unowned self] in alarms.append($0) })
    }

    override func tearDown() async throws {
        session?.stop()
        engine?.stop()
        subs = []
    }

    /// The engine as a process: up when spawned, writing its file.
    private func spawnsTheFake() {
        processes.onSpawn = { [unowned self] in
            processes.alive.insert(enginePid)
            processes.info = .success(engineInfo)
            return enginePid
        }
    }

    /// Fires the reconnect backoff until `condition` holds (the stub answers on its socket).
    private func pump(_ condition: @MainActor () -> Bool) async -> Bool {
        await eventually {
            if condition() { return true }
            await self.scheduler.fire()
            return condition()
        }
    }

    /// Fires the backoff `times` times, each attempt run until it waits on a scheduler again (or,
    /// when nothing retries any more, for at most a second: a bound, not a timing relied on).
    private func spin(_ times: Int, also other: ManualScheduler? = nil) async {
        for _ in 0..<times {
            await scheduler.fire()
            await other?.fire()
            _ = await eventually(timeout: 1) {
                let waits = await self.scheduler.waitingCount
                let others = await other?.waitingCount ?? 0
                return waits + others > 0
            }
        }
    }

    func testNoEngineFileStartsAnEngine() async throws {
        spawnsTheFake()
        supervisor.start()
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.spawns, 1)
        XCTAssertFalse(supervisor.recoveryPending, "a clean start offers nothing")
    }

    func testStaleEngineFileStartsAnEngineAndOffersRecovery() async throws {
        processes.info = .success(EngineConnectionInfo(port: 9, token: "old", pid: 4242))  // pid is gone
        spawnsTheFake()
        supervisor.start()
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.spawns, 1)
        XCTAssertTrue(processes.signals.isEmpty, "a dead pid is never signalled")
        XCTAssertTrue(supervisor.recoveryPending, "the last engine did not exit cleanly")
    }

    func testUnreadableEngineFileStartsAnEngine() async throws {
        processes.info = .failure(.unreadable("garbage"))
        spawnsTheFake()
        supervisor.start()
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.spawns, 1)
    }

    func testLiveEngineThatAnswersIsAttachedWithoutASpawn() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        supervisor.start()
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.spawns, 0)
        XCTAssertTrue(processes.signals.isEmpty)
    }

    /// A live engine at launch whose connections are refused, reset or closed (the engine itself
    /// closes those over its handshake limit, which any local program can fill) may be playing a
    /// show: it is never signalled and no second engine is started. The operator is told once and
    /// the app goes on trying until it answers.
    func testALiveEngineAtLaunchThatRefusesItsConnectionsIsNeverEnded() async throws {
        let refusing: Int32 = 777
        processes.info = .success(EngineConnectionInfo(port: deadPort, token: engine.token, pid: refusing))
        processes.alive = [refusing]
        spawnsTheFake()
        supervisor.start()
        let told = await pump { self.alarms == [.notResponding] }
        XCTAssertTrue(told)
        await spin(supervisor.probeAttempts * 3)
        XCTAssertTrue(processes.signals.isEmpty, "an engine that may be playing is never ended")
        XCTAssertEqual(processes.spawns, 0)
        XCTAssertEqual(alarms, [.notResponding], "the operator is told once")
        // Its port answers again: attached.
        processes.info = .success(EngineConnectionInfo(port: engine.port, token: engine.token, pid: refusing))
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertTrue(processes.signals.isEmpty)
    }

    /// An engine this app spawned that stays alive but never writes engine.json is given
    /// `startDeadline` (a slow cold start is not killed), then alarmed, ended (that pid only) and
    /// replaced (#486).
    func testASpawnedEngineThatNeverWritesItsFileIsAlarmedEndedAndReplaced() async throws {
        let wedged: Int32 = 200
        var spawnCount = 0
        processes.onSpawn = { [unowned self] in
            spawnCount += 1
            if spawnCount == 1 {
                processes.alive.insert(wedged)  // alive, no engine.json
                return wedged
            }
            processes.alive.insert(enginePid)
            processes.info = .success(engineInfo)
            return enginePid
        }
        supervisor.start()
        clock += supervisor.startDeadline - 1
        await spin(3)
        XCTAssertTrue(processes.signals.isEmpty, "still within the deadline: a slow start is not ended")
        XCTAssertEqual(processes.spawns, 1)
        clock += 1
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.signals.map(\.pid), [wedged])
        XCTAssertEqual(processes.signals.map(\.signal), [.terminate])
        XCTAssertEqual(processes.spawns, 2)
        XCTAssertEqual(alarms, [.startTimedOut])
    }

    /// The deadline never applies to an engine this run reached: its connection drops and its file
    /// is gone, long past the deadline, and it is neither signalled nor replaced while its pid lives.
    func testAReachedEngineWithoutItsFileIsNeverEndedForTheDeadline() async throws {
        spawnsTheFake()
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        processes.info = .failure(.missing)
        engine.dropConnections()
        _ = await eventually { self.session.connectionState != .connected }
        clock += 10 * supervisor.startDeadline
        await spin(3)
        XCTAssertTrue(processes.signals.isEmpty)
        XCTAssertEqual(processes.spawns, 1)
        XCTAssertEqual(alarms, [])
    }

    /// An engine that crashed and whose replacement is wedged: only the replacement's pid is signalled.
    func testAWedgedReplacementAfterACrashIsEndedAfterTheDeadline() async throws {
        let wedged: Int32 = 500
        var spawnCount = 0
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        processes.onSpawn = { [unowned self] in
            spawnCount += 1
            processes.alive.insert(wedged + Int32(spawnCount))
            return wedged + Int32(spawnCount)
        }
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        processes.alive = []
        processes.info = .failure(.missing)
        engine.dropConnections()
        _ = await pump { self.processes.spawns == 1 }
        clock += supervisor.startDeadline
        _ = await pump { self.processes.spawns == 2 }
        XCTAssertEqual(processes.signals.map(\.pid), [wedged + 1])
        XCTAssertEqual(alarms, [.engineStopped(crashed: false), .startTimedOut])
    }

    /// A miss, then a connection: the deadline is the plain one again, not doubled. The engine dies
    /// and its wedged replacement is ended at exactly `startDeadline` after its start.
    func testAConnectionResetsTheDoubledStartDeadline() async throws {
        var spawnCount = 0
        var bornAt = 0.0
        processes.onSpawn = { [unowned self] in
            spawnCount += 1
            bornAt = clock
            if spawnCount == 2 {
                processes.alive.insert(enginePid)
                processes.info = .success(engineInfo)
                return enginePid
            }
            let wedged = 600 + Int32(spawnCount)
            processes.alive.insert(wedged)
            return wedged
        }
        supervisor.start()
        clock += supervisor.startDeadline  // the first engine misses its deadline
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.signals.map(\.pid), [601])
        processes.alive = []
        processes.info = .failure(.missing)
        engine.dropConnections()
        _ = await pump { self.processes.spawns == 3 }
        clock = bornAt + supervisor.startDeadline - 1
        await spin(3)
        XCTAssertEqual(processes.signals.map(\.pid), [601], "within the plain deadline")
        clock += 1
        _ = await pump { self.processes.signals.count == 2 }
        XCTAssertEqual(processes.signals.map(\.pid), [601, 603], "ended at the plain deadline, not at twice it")
    }

    /// A start that needs longer than the first deadline still runs: each missed deadline doubles
    /// the next, and a connection resets it.
    func testAStartNeedingMoreThanTheFirstDeadlineEventuallyConnects() async throws {
        var next: Int32 = 300
        var current: Int32 = 0
        var bornAt = 0.0
        processes.onSpawn = { [unowned self] in
            next += 1
            current = next
            bornAt = clock
            processes.alive.insert(next)  // up, but writes its file only 100 s after its start
            return next
        }
        supervisor.start()
        for _ in 0..<40 where session.connectionState != .connected {
            clock += 10
            if processes.alive.contains(current), clock - bornAt >= 100 {
                processes.alive = [current]
                processes.info = .success(
                    EngineConnectionInfo(port: engine.port, token: engine.token, pid: current))
            }
            await spin(2)
        }
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.spawns, 2, "the 90 s deadline ended the first; the second had 180 s")
        XCTAssertEqual(processes.signals.map(\.pid), [301])
    }

    /// The alarm that the engine did not start in time goes away when the replacement answers.
    func testTheStartTimeoutAlarmIsTakenDownWhenTheReplacementConnects() async throws {
        let wedged: Int32 = 200
        var spawnCount = 0
        processes.onSpawn = { [unowned self] in
            spawnCount += 1
            if spawnCount == 1 {
                processes.alive.insert(wedged)
                return wedged
            }
            processes.alive.insert(enginePid)
            processes.info = .success(engineInfo)
            return enginePid
        }
        let presenter = RecordingPresenter()
        let controller = EngineAlarmController(
            session: session, supervisor: supervisor, presenter: presenter, alerts: { ScriptedAlerts() })
        supervisor.start()
        clock += supervisor.startDeadline
        await assertEventually { presenter.isVisible }
        XCTAssertEqual(presenter.shown.last?.message, loc("engine.alarm.startTimeout"))
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        await assertEventually { !presenter.isVisible }
        withExtendedLifetime(controller) {}
    }

    /// Replacements are within the spawn limit; past it the app stays alarmed, as for other
    /// start failures.
    func testEngineStartDeadlinesStayWithinTheSpawnLimit() async throws {
        var next: Int32 = 300
        supervisor.startDeadline = 5  // short enough that the spawns fall inside `spawnWindow`
        processes.onSpawn = { [unowned self] in
            next += 1
            processes.alive.insert(next)  // always alive, never writes engine.json
            return next
        }
        supervisor.start()
        for _ in 0..<8 {  // deadlines 5, 10, 20 s: the third spawn, at 15 s, ends at 35 s
            clock += 5
            await spin(3)
        }
        XCTAssertEqual(processes.spawns, supervisor.maxSpawns)
        XCTAssertEqual(alarms.last, .cannotStart(loc("engine.alarm.crashLoop")))
        XCTAssertEqual(processes.signals.count, supervisor.maxSpawns, "each wedged engine is ended once")
    }

    /// Spawned here, its file naming a port nobody answers on: alive, no connection can reach it.
    private func spawnsSilentEngines(silent: Int = 1) {
        var count = 0
        processes.onSpawn = { [unowned self] in
            count += 1
            if count > silent {
                processes.alive.insert(enginePid)
                processes.info = .success(engineInfo)
                return enginePid
            }
            let pid = 900 + Int32(count)
            processes.alive.insert(pid)
            processes.info = .success(EngineConnectionInfo(port: deadPort, token: engine.token, pid: pid))
            return pid
        }
    }

    private func alarmPanel() -> (RecordingPresenter, EngineAlarmController) {
        let presenter = RecordingPresenter()
        let controller = EngineAlarmController(
            session: session, supervisor: supervisor, presenter: presenter, alerts: { ScriptedAlerts() })
        return (presenter, controller)
    }

    /// The flow of #562: the alarm goes up after `probeAttempts`, nothing is signalled while the
    /// deadline runs, and the alarm comes down when the engine answers.
    func testASpawnedEngineWithItsFileThatNeverAnswersRaisesTheAlarmAndItComesDownWhenItAnswers() async throws {
        spawnsSilentEngines()
        let (presenter, controller) = alarmPanel()
        supervisor.start()
        let alarmed = await pump { !self.alarms.isEmpty }
        XCTAssertTrue(alarmed)
        XCTAssertEqual(alarms, [.newEngineNotAnswering])
        XCTAssertTrue(presenter.isVisible)
        XCTAssertEqual(presenter.shown.last?.title, loc("engine.alarm.notResponding"))
        XCTAssertEqual(presenter.shown.last?.message, loc("engine.alarm.newEngineNotAnswering"))
        clock += supervisor.startDeadline - 1
        await spin(5)
        XCTAssertEqual(alarms, [.newEngineNotAnswering], "raised once")
        XCTAssertTrue(processes.signals.isEmpty, "within the deadline")
        XCTAssertEqual(processes.spawns, 1)
        processes.info = .success(EngineConnectionInfo(port: engine.port, token: engine.token, pid: 901))
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        await assertEventually { !presenter.isVisible }
        XCTAssertEqual(alarms, [.newEngineNotAnswering])
        XCTAssertTrue(processes.signals.isEmpty)
        withExtendedLifetime(controller) {}
    }

    /// Past the deadline it is ended (nothing plays on an engine nothing reached) and replaced; the
    /// next silent one has its own attempts and a doubled deadline; the alarm comes down when one
    /// answers.
    func testASpawnedEngineThatNeverAnswersIsEndedAndReplacedAfterTheDeadline() async throws {
        spawnsSilentEngines(silent: 2)
        let (presenter, controller) = alarmPanel()
        supervisor.start()
        _ = await pump { self.alarms.count == 1 }
        clock += supervisor.startDeadline
        _ = await pump { self.processes.spawns == 2 }
        XCTAssertEqual(processes.signals.map(\.pid), [901])
        XCTAssertEqual(processes.signals.map(\.signal), [.terminate])
        XCTAssertEqual(alarms, [.newEngineNotAnswering, .startTimedOut])
        XCTAssertEqual(presenter.shown.last?.message, loc("engine.alarm.startTimeout"))
        _ = await pump { self.alarms.count == 3 }
        XCTAssertEqual(alarms.last, .newEngineNotAnswering, "the new engine's own attempts")
        clock += supervisor.startDeadline
        await spin(5)
        XCTAssertEqual(processes.signals.map(\.pid), [901], "its deadline is twice the first")
        clock += supervisor.startDeadline
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.signals.map(\.pid), [901, 902])
        XCTAssertEqual(processes.spawns, 3)
        XCTAssertEqual(alarms, [.newEngineNotAnswering, .startTimedOut, .newEngineNotAnswering, .startTimedOut])
        await assertEventually { !presenter.isVisible }
        withExtendedLifetime(controller) {}
    }

    /// The app stalled past the deadline with attempts still to fail: the end is announced all the
    /// same, by the alarm that says what is happening, and the other is not raised after it.
    func testASpawnedEngineEndedBeforeItsAttemptsHaveFailedIsStillAnnounced() async throws {
        spawnsSilentEngines()
        supervisor.start()
        let firstFailed = await eventually { await self.scheduler.waitingCount > 0 }
        XCTAssertTrue(firstFailed)
        clock += supervisor.startDeadline
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.signals.map(\.pid), [901])
        XCTAssertEqual(alarms, [.startTimedOut])
    }

    /// A slow valid start: the control loop has not sent its first welcome. Nothing is said before
    /// the third handshake timeout (about 30 s after the file), and it answers with no signal.
    func testASpawnedEngineSlowToItsFirstWelcomeIsNotAlarmedBeforeItsAttemptsAndNeverSignalled() async throws {
        spawnsTheFake()
        engine.welcomeFault = .silent
        supervisor.start()
        for attempt in 1...supervisor.probeAttempts {
            XCTAssertEqual(alarms, [], "before attempt \(attempt) has failed")
            let waiting = await eventually {
                await self.scheduler.fire()
                return await self.handshakeScheduler.waitingCount > 0
            }
            XCTAssertTrue(waiting)
            await handshakeScheduler.fire()
            if attempt < supervisor.probeAttempts {
                let next = await eventually { await self.scheduler.waitingCount > 0 }
                XCTAssertTrue(next)
            }
        }
        await assertEventually { self.alarms == [.newEngineNotAnswering] }
        engine.welcomeFault = .none
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertTrue(processes.signals.isEmpty)
        XCTAssertEqual(processes.spawns, 1)
    }

    /// The engine's own snapshot wait can end first: an `internal` error before the welcome is no
    /// answer either.
    func testASpawnedEngineThatOnlyAnswersWithAnErrorRaisesTheAlarm() async throws {
        spawnsTheFake()
        engine.refuseAuth = .internal
        supervisor.start()
        let alarmed = await pump { !self.alarms.isEmpty }
        XCTAssertTrue(alarmed)
        XCTAssertEqual(alarms, [.newEngineNotAnswering])
        XCTAssertTrue(processes.signals.isEmpty)
    }

    func testASpawnedEngineThatAnswersOnTheFirstProbeGetsNoAlarm() async throws {
        spawnsTheFake()
        let (presenter, controller) = alarmPanel()
        supervisor.start()
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(engine.connectCount, 1)
        XCTAssertEqual(alarms, [])
        XCTAssertTrue(presenter.shown.isEmpty)
        XCTAssertTrue(processes.signals.isEmpty)
        withExtendedLifetime(controller) {}
    }

    /// Once reached, a spawned engine is an engine like any other: however long it stays silent, a
    /// running show is never ended for it.
    func testASpawnedEngineReachedOnceAndThenSilentIsNeverEndedOrAlarmed() async throws {
        spawnsTheFake()
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        processes.info = .success(EngineConnectionInfo(port: deadPort, token: engine.token, pid: enginePid))
        engine.dropConnections()
        await spin(5)
        clock += 10 * supervisor.startDeadline
        await spin(10)
        XCTAssertNotEqual(session.connectionState, .connected)
        XCTAssertTrue(processes.signals.isEmpty)
        XCTAssertEqual(processes.spawns, 1)
        XCTAssertEqual(alarms, [])
        XCTAssertNil(supervisor.engineNotReached)
    }

    /// The same one step later: the replacement after a crash writes its file and never answers.
    func testASilentReplacementAfterACrashIsAlarmedThenEnded() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        spawnsSilentEngines()
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        processes.alive = []
        processes.info = .failure(.missing)
        engine.dropConnections()
        let alarmed = await pump { self.alarms.count == 2 }
        XCTAssertTrue(alarmed)
        XCTAssertEqual(alarms, [.engineStopped(crashed: false), .newEngineNotAnswering])
        XCTAssertTrue(processes.signals.isEmpty)
        clock += supervisor.startDeadline
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.signals.map(\.pid), [901])
        XCTAssertEqual(alarms, [.engineStopped(crashed: false), .newEngineNotAnswering, .startTimedOut])
    }

    /// An engine that accepts the connection but is slow to send its welcome (its control loop
    /// is busy while the audio thread plays) is never ended for it (#268).
    func testALaunchHandshakeTimeoutIsBusyNotSilence() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        engine.welcomeFault = .silent
        let presenter = RecordingPresenter()
        let alerts = ScriptedAlerts()
        let controller = EngineAlarmController(
            session: session, supervisor: supervisor, presenter: presenter, alerts: { alerts })
        supervisor.start()
        var timeouts = 0
        for _ in 0..<(supervisor.probeAttempts * 3) {
            let waiting = await eventually {
                await self.scheduler.fire()  // the reconnect backoff
                return await self.handshakeScheduler.waitingCount > 0
            }
            XCTAssertTrue(waiting)
            await handshakeScheduler.fire()
            timeouts += 1
        }
        XCTAssertGreaterThan(timeouts, supervisor.probeAttempts)
        XCTAssertTrue(processes.signals.isEmpty, "a slow welcome never ends the engine")
        XCTAssertEqual(processes.spawns, 0)
        XCTAssertEqual(alarms, [.notResponding], "the operator is told once, the engine is left alone")
        XCTAssertTrue(presenter.isVisible, "the alarm is up")
        XCTAssertEqual(presenter.shown.last?.title, loc("engine.alarm.notResponding"))
        XCTAssertEqual(presenter.shown.last?.message, loc("engine.alarm.notRespondingMessage"))
        // It answers in the end: attached, nothing was lost, and the alarm (which says to quit the
        // engine) goes away.
        engine.welcomeFault = .none
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        await assertEventually { !presenter.isVisible }
        _ = controller
    }

    /// An engine whose `engine.json` says its shutdown has begun is not attached to and never
    /// signalled: the app waits for it to exit, then starts the next engine. No alarm.
    func testAStoppingEngineIsWaitedForThenReplacedWithoutASignalOrAlarm() async throws {
        let stopping: Int32 = 779
        processes.info = .success(
            EngineConnectionInfo(port: engine.port, token: engine.token, pid: stopping, stopping: true))
        processes.alive = [stopping]
        spawnsTheFake()
        let waits = ManualScheduler()
        let supervisor = EngineSupervisor(processes: processes, session: session, scheduler: waits, now: { 0 })
        var alarms: [EngineSupervisor.Alarm] = []
        subs.append(supervisor.alarms.sink { alarms.append($0) })
        supervisor.start()
        await spin(10, also: waits)
        XCTAssertEqual(engine.connectCount, 0, "a stopping engine is not attached to")
        XCTAssertEqual(processes.spawns, 0, "its lock would refuse a second engine")
        // It exits and removes its file.
        processes.alive = []
        processes.info = .failure(.missing)
        await waits.fire()
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.spawns, 1)
        XCTAssertTrue(processes.signals.isEmpty)
        XCTAssertTrue(alarms.isEmpty)
        XCTAssertTrue(supervisor.recoveryPending, "its shutdown autosaved whatever was unsaved")
    }

    /// One still stopping past its own exit deadline is reported, still never signalled, and
    /// replaced once it has gone; the alarm goes away when the new engine answers.
    func testAnEngineStillStoppingPastItsDeadlineIsAlarmedButNeverSignalled() async throws {
        let stopping: Int32 = 780
        processes.info = .success(
            EngineConnectionInfo(port: engine.port, token: engine.token, pid: stopping, stopping: true))
        processes.alive = [stopping]
        spawnsTheFake()
        let presenter = RecordingPresenter()
        let alerts = ScriptedAlerts()
        let controller = EngineAlarmController(
            session: session, supervisor: supervisor, presenter: presenter, alerts: { alerts })
        supervisor.start()
        let alarmed = await pump { self.alarms == [.stillStopping] }
        XCTAssertTrue(alarmed)
        XCTAssertEqual(presenter.shown.last?.title, loc("engine.alarm.stillStopping"))
        XCTAssertTrue(processes.signals.isEmpty)
        XCTAssertEqual(processes.spawns, 0)
        // It is forced out at its deadline, which removes its file too: its final writes may not
        // have finished, so the autosaves are still offered (#388).
        processes.alive = []
        processes.info = .failure(.missing)
        let ok = await pump { self.session.connectionState == .connected }
        XCTAssertTrue(ok)
        XCTAssertEqual(processes.spawns, 1)
        XCTAssertTrue(processes.signals.isEmpty)
        await assertEventually { !presenter.isVisible }
        await assertEventually { self.engine.requestCount { $0 == .scanRecovery } == 1 }
        _ = controller
    }

    /// The engine this app was connected to began its shutdown and left its file (killed, or its
    /// removal blocked on a hung disk): it stopped, it did not crash.
    func testAnEngineThatLeftAStoppingFileStoppedRatherThanCrashed() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        var left = engineInfo
        left.stopping = true
        processes.info = .success(left)
        processes.alive = []
        engine.dropConnections()
        _ = await pump { !self.alarms.isEmpty }
        XCTAssertEqual(alarms, [.engineStopped(crashed: false)])
        XCTAssertTrue(supervisor.recoveryPending)
    }

    func testASpawnedEngineThatMissedItsDeadlineAndIgnoresSigtermGetsSigkill() async throws {
        let wedged: Int32 = 778
        var spawnCount = 0
        processes.diesOn = ["kill"]
        // The replacement is up (its file not written yet), so no further attempt spawns another.
        processes.onSpawn = { [unowned self] in
            spawnCount += 1
            if spawnCount == 1 {
                processes.alive.insert(wedged)  // alive, no engine.json
                return wedged
            }
            processes.alive.insert(enginePid)
            return enginePid
        }
        supervisor.start()
        clock += supervisor.startDeadline
        let spawned = await pump { self.processes.spawns == 2 }
        XCTAssertTrue(spawned)
        XCTAssertEqual(processes.signals.map(\.signal), [.terminate, .kill])
        XCTAssertEqual(processes.signals.map(\.pid), [wedged, wedged])
    }

    func testAnEngineThatAnswersWithAnErrorAtLaunchIsNotEnded() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        engine.refuseAuth = .internal  // it answers, with a refusal
        supervisor.start()
        await spin(10)
        XCTAssertTrue(processes.signals.isEmpty, "only silence ends an engine")
        XCTAssertEqual(processes.spawns, 0)
    }

    func testAnEngineThisRunTalkedToIsNeverSignalled() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        // Alive but silent from now on (a hung engine): retried, never ended, no alarm.
        processes.info = .success(EngineConnectionInfo(port: deadPort, token: engine.token, pid: enginePid))
        engine.dropConnections()
        await spin(20)
        XCTAssertNotEqual(session.connectionState, .connected)
        XCTAssertTrue(processes.signals.isEmpty)
        XCTAssertEqual(processes.spawns, 0)
        XCTAssertTrue(alarms.isEmpty)
    }

    func testAGracefulExitNotAskedForIsAnAlarmButNotACrash() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        // Someone else stopped the engine: it removed its file.
        processes.alive = []
        processes.info = .failure(.missing)
        engine.dropConnections()
        _ = await pump { !self.alarms.isEmpty }
        XCTAssertEqual(alarms, [.engineStopped(crashed: false)])
        XCTAssertEqual(processes.spawns, 1, "a new engine is started for the open windows")
    }

    func testACrashLoopIsCappedAndAlarmed() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        processes.alive = []  // crashed; every new engine dies at once (onSpawn: nothing comes up)
        processes.info = .success(EngineConnectionInfo(port: deadPort, token: engine.token, pid: enginePid))
        engine.dropConnections()
        _ = await pump { self.alarms.count == 2 }
        XCTAssertEqual(alarms, [.engineStopped(crashed: true), .cannotStart(loc("engine.alarm.crashLoop"))])
        XCTAssertEqual(processes.spawns, 3)
        // A minute later it tries again.
        clock += 61
        _ = await pump { self.processes.spawns == 4 }
        XCTAssertEqual(processes.spawns, 4)
    }

    func testAMissingEngineProgramIsAnAlarm() async throws {
        processes.spawnError = .missingExecutable("/x/openlab-engine")
        supervisor.start()
        XCTAssertEqual(alarms, [.cannotStart(String(format: loc("engine.alarm.missing"), "/x/openlab-engine"))])
    }

    /// A quit while the engine this app just started is still coming up ends it: no app would
    /// ever connect, so it would run on in the background holding the audio device.
    func testQuitBeforeAStartedEngineIsReachedEndsIt() async throws {
        processes.onSpawn = { [unowned self] in
            processes.alive.insert(enginePid)
            return enginePid  // up, but engine.json not written yet
        }
        supervisor.start()
        _ = await pump { self.supervisor.engineNotReached != nil }
        let app = AppController(session: session, supervisor: supervisor, scheduler: ManualScheduler())
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        let quit = await app.prepareToQuit()
        XCTAssertTrue(quit)
        XCTAssertTrue(alerts.log.isEmpty, "nothing plays on it: no prompt")
        XCTAssertEqual(processes.signals.map(\.pid), [enginePid])
        XCTAssertEqual(processes.signals.map(\.signal), [.terminate])
        await spin(5)
        XCTAssertEqual(processes.spawns, 1, "no engine is started after the quit")
    }

    /// The quit's other side: an engine this run reached gets `goodbye`, never a signal.
    func testQuitNeverSignalsAnEngineThisRunReached() async throws {
        engine.appWorkspaces = [StubEngine.workspaceEntry(doc: 1, dirty: true)]
        spawnsTheFake()
        supervisor.start()
        _ = await pump { self.session.stores["1"]?.document?.dirty == true }
        let app = AppController(session: session, supervisor: supervisor, scheduler: ManualScheduler())
        let alerts = ScriptedAlerts()
        alerts.saveChoices = [.dontSave]  // the stub's workspace has unsaved changes
        app.alerts = alerts
        let quit = await app.prepareToQuit()
        XCTAssertTrue(quit)
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("unsaved") }.count, 1, "asked about the unsaved show")
        await assertEventually { self.engine.received.contains { $0 == .goodbye(shutdown: true) } }
        XCTAssertTrue(processes.signals.isEmpty)
    }

    func testAShutdownIsNotACrash() async throws {
        processes.info = .success(engineInfo)
        processes.alive = [enginePid]
        supervisor.start()
        _ = await pump { self.session.connectionState == .connected }
        await session.shutdown()
        await assertEventually { self.engine.received.contains { $0 == .goodbye(shutdown: true) } }
        processes.alive = []
        processes.info = .failure(.missing)
        await spin(5)
        XCTAssertTrue(alarms.isEmpty)
        XCTAssertEqual(processes.spawns, 0)
    }
}

/// Each wait returns when the first engine (the one `HidesFirstRunFile` spawned) has exited.
private struct WaitsForFirstEngineExit: openLab.Scheduler {
    let exited: @MainActor @Sendable () async -> Void
    func sleep(seconds: Double) async throws { await exited() }
}

/// The real process table with the first engine's `engine.json` out of the app's sight until the
/// app has ended that engine: an engine that is alive and never reaches the app, as a wedged
/// start looks to it.
@MainActor
private final class HidesFirstRunFile: EngineProcesses {
    let real: SystemEngineProcesses
    /// When set, the first run's file is seen, naming this port nobody answers on.
    let closedPort: UInt16?
    private(set) var spawned: [Int32] = []
    private(set) var signalled: [Int32] = []
    init(_ real: SystemEngineProcesses, closedPort: UInt16? = nil) {
        self.real = real
        self.closedPort = closedPort
    }

    func readInfo() -> Result<EngineConnectionInfo, EngineConnectionInfo.LoadError> {
        guard signalled.isEmpty else { return real.readInfo() }
        guard let closedPort else { return .failure(.missing) }
        return real.readInfo().map {
            var info = $0
            info.port = closedPort
            return info
        }
    }
    func isEngine(_ pid: Int32) -> Bool { real.isEngine(pid) }
    func signal(_ pid: Int32, _ signal: EngineSignal) {
        signalled.append(pid)
        real.signal(pid, signal)
    }
    func spawnEngine() throws -> Int32 {
        let pid = try real.spawnEngine()
        spawned.append(pid)
        return pid
    }
}

/// The whole path through the app on the real engine: the supervisor starts the bundled engine
/// the way the app does (`SystemEngineProcesses`, here on the stepped virtual device in a folder
/// of the test's own), the engine is killed (SIGKILL, as a crash ends it), and the alarm, the new
/// engine, the reattached windows and the recovery offers follow.
@MainActor
final class EngineCrashFlowTests: XCTestCase {
    private let scheduler = ManualScheduler()
    /// The app's connections (`holdResults`: the engine's answers wait until released).
    private let tap = WireTap()
    private var runs: EngineRuns!
    private var processes: SystemEngineProcesses!
    private var app: AppController!
    private var alarm: EngineAlarmController!
    private var presenter: RecordingPresenter!
    private var alerts: ScriptedAlerts!
    private var supervisor: EngineSupervisor!
    private var spawned: [Int32] = []
    private var hiding: HidesFirstRunFile?
    /// The supervisor's clock: stepped by `pump` until the first engine has been ended.
    private var stepClock = 0.0
    private let intro = TestSnapshots.intro

    override func setUp() async throws {
        runs = try EngineRuns()
    }

    /// The app with Hamlet (the demo show, a cue playing and an unsaved edit) and A (an empty show)
    /// open. `before`: what happens in the folder before the app starts its engine.
    private func launch(
        hidingFirstRun: Bool = false, firstRunPort: UInt16? = nil, launchDefaults: UserDefaults? = nil,
        displays: String? = nil
    ) async throws {
        let support = runs.support
        processes = SystemEngineProcesses(
            infoURL: runs.infoURL, watchStderr: false,
            arguments: TestEngineOptions(clock: .stepped, appSupport: support, displays: displays).engineArguments,
            watchStdin: true)
        let supervised: EngineProcesses =
            hidingFirstRun ? HidesFirstRunFile(processes, closedPort: firstRunPort) : processes
        hiding = supervised as? HidesFirstRunFile
        let session = EngineSession(transport: tap, infoProvider: { supervised.readInfo() }, scheduler: scheduler)
        // The real engine takes milliseconds to exit on SIGTERM: the supervisor's wait for it follows
        // the process, not a count of yields.
        let exitWait = WaitsForFirstEngineExit { [unowned self] in
            _ = await eventually(timeout: 10) {
                guard let first = self.hiding?.spawned.first else { return true }
                return !self.processes.isEngine(first)
            }
        }
        supervisor = EngineSupervisor(
            processes: supervised, session: session, scheduler: hidingFirstRun ? exitWait : ImmediateScheduler(),
            now: { [unowned self] in stepClock })
        app = AppController(session: session, scheduler: ManualScheduler(), launchDefaults: launchDefaults)
        alerts = ScriptedAlerts()
        app.alerts = alerts
        app.recentURLs = { [] }
        presenter = RecordingPresenter()
        alarm = EngineAlarmController(
            session: session, supervisor: supervisor, presenter: presenter, alerts: { [unowned self] in alerts })
        app.beginLaunch()
        supervisor.start()
        // engine.json appears once the engine is up: the reconnect backoff is fired until then.
        let up = await pump { session.connectionState == .connected }
        XCTAssertTrue(up, "the supervisor started the engine and the app reached it")
        // The tests that follow ask for opens themselves, once connected, and run the launch choice
        // (if any) themselves: nothing waits for it.
        app.awaitingLaunch = false
    }

    private func openShows() async throws {
        let session = app.session
        _ = await session.open(path: try runs.show("Demo", named: "Hamlet"))
        _ = await session.open(path: try runs.show("Second", named: "A"))
        await assertEventually {
            self.app.allWindows.count == 2 && session.stores.values.allSatisfy { $0.model != nil }
                && session.stores.values.allSatisfy { $0.connectionState == .connected }
        }
        let hamlet = try XCTUnwrap(hamletStore)
        _ = await hamlet.go(list: TestSnapshots.mainList)
        try await advance(0.1)
        await assertEventually { hamlet.cueStates[self.intro]?.state == .running }
        _ = await hamlet.send(command: .setProperty(intro, .name("Unsaved")))
        await assertEventually { hamlet.document?.dirty == true }
    }

    private var hamletStore: WorkspaceStore? {
        app.session.orderedStores.first { $0.store.model?.name == "Hamlet" }?.store
    }

    private func advance(_ seconds: Double) async throws {
        let frames = UInt64((seconds * TestEngine.rate).rounded())
        guard case .success = await app.session.appClient.send({ .request(id: $0, .advance(frames: frames)) }) else {
            throw TestEngineError.refused("advance")
        }
    }

    /// The app's engine has written the autosaves of `names` (`waitForAutosaves`).
    private func autosaved(_ names: String..., file: StaticString = #filePath, line: UInt = #line) async {
        let ok = await waitForAutosaves(Set(names), on: app.session.appClient)
        XCTAssertTrue(ok, "autosaves of \(names) written", file: file, line: line)
    }

    /// Kills the running engine (SIGKILL): its engine.json and autosaves stay behind.
    private func crash() async throws {
        guard case .success(let info) = processes.readInfo() else { return XCTFail("no engine.json") }
        spawned.append(info.pid)
        processes.signal(info.pid, .kill)
        await assertEventually { !self.processes.isEngine(info.pid) }
    }

    override func tearDown() async throws {
        tap.holdResults = false
        tap.releaseResults()
        app?.closeAllWindows()
        app?.session.stop()
        if let processes, case .success(let info) = processes.readInfo(), processes.isEngine(info.pid) {
            processes.signal(info.pid, .kill)
            _ = await eventually { !processes.isEngine(info.pid) }
        }
        runs?.endAll()
        (app, alarm, supervisor, presenter, delegate) = (nil, nil, nil, nil, nil)
    }

    private func pump(_ condition: @MainActor () -> Bool) async -> Bool {
        await eventually {
            if condition() { return true }
            // Only once the first engine's own file exists: SIGTERM must reach an engine that holds
            // the lock and has its signal handling up.
            // An engine whose file the app can see is first reported: how many attempts fail per
            // poll depends on the machine, so the clock waits for what the panel shows.
            if let hiding = self.hiding, hiding.signalled.isEmpty, case .success = hiding.real.readInfo(),
                hiding.closedPort == nil
                    || self.presenter.shown.last?.message == loc("engine.alarm.newEngineNotAnswering")
            {
                self.stepClock += 5
            }
            await self.scheduler.fire()
            return condition()
        }
    }

    /// An engine that is alive but never shows the app an `engine.json` is ended after the start
    /// deadline (SIGTERM: the real engine exits and releases its instance lock), and the replacement
    /// takes the lock and connects (#486).
    func testAnEngineTheAppNeverSeesStartIsEndedAndReplacedByOneThatConnects() async throws {
        try await launch(hidingFirstRun: true)
        let hiding = try XCTUnwrap(hiding)
        let first = try XCTUnwrap(hiding.spawned.first)
        XCTAssertEqual(hiding.signalled, [first], "only the engine that never came up was signalled")
        XCTAssertEqual(hiding.spawned.count, 2)
        XCTAssertFalse(processes.isEngine(first), "the first engine exited on SIGTERM")
        guard case .success(let info) = processes.readInfo() else { return XCTFail("no engine.json") }
        XCTAssertEqual(info.pid, hiding.spawned.last)
    }

    /// An engine whose `engine.json` is there but which the app cannot reach (#562): the alarm goes
    /// up, the real engine is ended (SIGTERM), the replacement connects and the alarm comes down.
    func testAnEngineThatWroteItsFileButIsNeverReachedIsAlarmedEndedAndReplaced() async throws {
        try await launch(hidingFirstRun: true, firstRunPort: try StubEngine.closedPort())
        let hiding = try XCTUnwrap(hiding)
        let first = try XCTUnwrap(hiding.spawned.first)
        XCTAssertEqual(hiding.signalled, [first], "only the engine nothing reached was signalled")
        XCTAssertEqual(hiding.spawned.count, 2)
        XCTAssertFalse(processes.isEngine(first), "the first engine exited on SIGTERM")
        XCTAssertEqual(
            presenter.shown.map(\.title), [loc("engine.alarm.notResponding"), loc("engine.alarm.cannotStart")])
        XCTAssertEqual(
            presenter.shown.map(\.message),
            [loc("engine.alarm.newEngineNotAnswering"), loc("engine.alarm.startTimeout")])
        await assertEventually { !self.presenter.isVisible }
    }

    /// The engine alarms say whether playback is still going, what openLab does and what the operator
    /// does, in plain words: no process ids, signals or file names.
    func testEngineAlarmTextsSayWhatHappenedToPlaybackAndWhatToDo() {
        let keys = [
            "restarting", "restartedMessage", "back", "notRespondingMessage", "newEngineNotAnswering",
            "stillStoppingMessage", "startTimeout", "version", "crashLoop", "unkillable", "spawnFailed",
        ]
        for key in keys {
            // The spawn failure is filled in with its cause, so it is checked as shown.
            let text = key == "spawnFailed" ? EngineSupervisor.spawnFailedText(ENOENT) : loc("engine.alarm.\(key)")
            XCTAssertTrue(text.hasSuffix("."), "\(key): \(text)")
            XCTAssertFalse(text.contains("%"), "\(key): a placeholder is left in \(text)")
            for jargon in ["pid", "SIGKILL", "signal", "engine.json", "exit code", "port "] {
                XCTAssertFalse(text.contains(jargon), "\(key) mentions \(jargon): \(text)")
            }
        }
        XCTAssertTrue(loc("engine.alarm.restarting").contains("have stopped"), "a crash says cues stopped")
        XCTAssertTrue(loc("engine.alarm.restarting").contains("Check the cue list"), "and what to do")
        XCTAssertTrue(loc("engine.alarm.notRespondingMessage").contains("sound may still be playing"))
        XCTAssertTrue(loc("engine.alarm.newEngineNotAnswering").contains("Nothing is playing"))
        XCTAssertTrue(loc("engine.alarm.version").contains("no show can play"))
    }

    func testEngineCrashAlarmsStartsANewEngineReattachesAndOffersRecovery() async throws {
        try await launch()
        try await openShows()
        let windows = app.allWindows.map(ObjectIdentifier.init)
        guard case .success(let oldInfo) = processes.readInfo() else { return XCTFail() }
        // What VoiceOver is told: the engine lost, then back, once each.
        let (listening, announce) = (SpokenNotices.isListening, SpokenNotices.announce)
        defer { (SpokenNotices.isListening, SpokenNotices.announce) = (listening, announce) }
        var told: [String] = []
        SpokenNotices.isListening = { true }
        SpokenNotices.announce = { text, _ in told.append(text) }
        try await crash()

        let back = await pump { self.presenter.detail.contains(loc("engine.alarm.back")) }
        XCTAssertTrue(back, "alarm, new engine and reattach")
        let (lost, again) = (loc("engine.alarm.crashed"), loc("engine.alarm.restarted"))
        let engine = told.filter { $0.hasPrefix(lost) || $0.hasPrefix(again) }
        XCTAssertEqual(engine.count, 2, "\(told)")
        XCTAssertTrue(engine.first?.hasPrefix(lost) == true, "\(told)")
        XCTAssertEqual(presenter.shown.first?.title, loc("engine.alarm.crashed"))
        XCTAssertEqual(presenter.shown.first?.message, loc("engine.alarm.restarting"))
        guard case .success(let newInfo) = processes.readInfo() else { return XCTFail() }
        XCTAssertNotEqual(newInfo.pid, oldInfo.pid, "a new engine was started")
        XCTAssertNotEqual(newInfo.token, oldInfo.token)
        // The same windows, bound to the reopened shows; none made twice.
        XCTAssertEqual(app.allWindows.map(ObjectIdentifier.init), windows)
        XCTAssertEqual(app.windows.count, 2)
        XCTAssertEqual(Set(app.session.stores.values.compactMap { $0.model?.name }), ["Hamlet", "A"])
        XCTAssertTrue(
            presenter.detail.contains(String(format: loc("engine.alarm.editsLostOne"), "Hamlet")),
            "the dirty show had no newer autosave: its lost edits are listed")
        await assertEventually("Hamlet is its file again") { self.hamletStore?.model?.cue(self.intro)?.name == "Intro" }
        XCTAssertTrue(presenter.isVisible)
        // Nothing modal ran by itself.
        XCTAssertTrue(alerts.log.isEmpty)
    }

    /// VID-12: a stage with its black up, the engine killed and relaunched by the app: the output
    /// display shows black, never the desktop, from the kill on, through the relaunch (which
    /// reopens the workspace with the stage's black down) until Esc (the app's backstop;
    /// BlackBackstopTests for the rest).
    func testAKeepBlackStageShowsBlackNeverTheDesktopWhileTheEngineIsKilledAndRelaunched() async throws {
        try await launch(displays: BlackBackstopTests.displays)
        app.backstop.readDisplays = { BlackBackstopTests.virtual }
        app.backstop.displaysChanged()
        let session = app.session
        await assertEventually("the stage host listed its displays") {
            guard case .success(let ok) = await session.appClient.send({ .request(id: $0, .listDisplays) }),
                case .displays(let list, _)? = ok.data
            else { return false }
            return list.count == 2
        }
        _ = await session.open(path: try runs.show("Video", named: "Cyc"))
        await assertEventually { session.stores.values.first?.model != nil }
        let store = try XCTUnwrap(session.stores.values.first)
        let stage: ModelID = "00000000-0000-0000-0000-0000000000f1"
        guard case .success = await store.setStageDisplay(stage, display: "V1"),
            case .success = await store.send(
                command: .setStage(stage, .object(["type": .string("keep_black"), "value": .bool(true)]))),
            case .success = await store.save(),
            // A picture shown on it (the test card): its black is up from then on.
            case .success = await store.client.send({ .request(id: $0, .stageTestCard(stage: stage, frame: 1)) })
        else { return XCTFail("the stage was not set up") }
        let shown: @MainActor () -> Bool = {
            store.stageState(stage) == "shown"
        }
        // `video_outputs` pushes go at most every 100 ms of the stepped clock.
        let up = await eventually {
            try? await self.advance(0.11)
            return shown() && self.app.backstop.windows["V1"] != nil
        }
        XCTAssertTrue(up, "the stage is up black, the backstop under it")
        let window = try XCTUnwrap(app.backstop.windows["V1"])
        XCTAssertTrue(window.isVisible)
        XCTAssertEqual(window.frame, BlackBackstopTests.v1Frame)

        var uncovered = false
        let covered: @MainActor () -> Void = {
            if self.app.backstop.windows["V1"] !== window || !window.isVisible { uncovered = true }
        }
        try await crash()
        covered()
        let back = await pump {
            covered()
            return self.presenter.detail.contains(loc("engine.alarm.back"))
        }
        XCTAssertTrue(back, "a new engine reattached the workspace")
        // The new engine opened the workspace with the stage's black down (no picture played on it
        // there yet): the app carries the black through, so the display never shows the desktop.
        let told = await eventually {
            covered()
            try? await self.advance(0.11)
            let entry = store.videoOutputs.stage(stage)
            return store.stageState(stage) == "hidden" && entry?.panicked == true
        }
        XCTAssertTrue(told, "the new engine's stage host has the stage hidden")
        await settle()
        covered()
        XCTAssertFalse(uncovered, "the backstop stayed up from the kill on, through the relaunch")
        XCTAssertTrue(app.backstop.windows["V1"] === window && window.isVisible)
        // Esc takes it away.
        app.beep = {}
        _ = await app.panicAll()
        XCTAssertNil(app.backstop.windows["V1"])
        XCTAssertFalse(window.isVisible)
    }

    /// The output override lives in the engine only: after a crash and restart the app follows the
    /// new engine's status (the override is off again), its panel with it.
    func testAnEngineRestartTheAppSurvivesLeavesThePanelMatchingTheNewEngine() async throws {
        try await launch()
        try await openShows()
        let hamlet = try XCTUnwrap(hamletStore)
        let wc = try XCTUnwrap(app.controllers[ObjectIdentifier(hamlet)])
        app.showOverrideControls()
        _ = await app.session.setOutputOverrides(
            network: NetworkOutputOverrides(externalDisabled: true, localDisabled: true))
        let shown = await eventually {
            try? await self.advance(0.3)
            return self.app.overrides.localOutputSwitch.state == .off
        }
        XCTAssertTrue(shown, "the switch follows the engine")
        try await crash()
        let back = await pump { self.presenter.detail.contains(loc("engine.alarm.back")) }
        XCTAssertTrue(back)
        let matched = await eventually {
            try? await self.advance(0.3)
            return self.app.overrides.localOutputSwitch.state == .on
                && wc.store.status != nil
        }
        XCTAssertTrue(matched, "the new engine has no override, so the switch shows none")
    }

    /// Flow `input_is_on_after_a_restart`: network input off stays off over a close and an open of the show, and is
    /// on again with a new engine: the footer says nothing and the switches agree.
    func testInputIsOnAfterARestart() async throws {
        try await launch()
        let shows = [try runs.show("Demo", named: "Hamlet"), try runs.show("Second", named: "A")]
        for path in shows { await app.openWorkspace(url: URL(fileURLWithPath: path)) }
        await assertEventually { self.app.allWindows.count == 2 && self.hamletStore != nil }
        app.showOverrideControls()
        addTeardownBlock { @MainActor in self.app?.overrides.panel?.close() }
        func shown(off: Bool) async -> Bool {
            await eventually {
                try? await self.advance(0.3)
                let footers = self.app.allWindows.map(\.footer)
                return !footers.isEmpty && footers.allSatisfy { $0.inputOffMark.isHidden != off }
                    && self.app.allWindows.allSatisfy { $0.store.status != nil }
                    && [self.app.overrides.externalInputSwitch, self.app.overrides.localInputSwitch]
                        .allSatisfy { $0.isEnabled && $0.state == (off ? .off : .on) }
            }
        }
        await app.setNetworkInputOverrides(NetworkInputOverrides(externalDisabled: true, localDisabled: true))
        let off = await shown(off: true)
        XCTAssertTrue(off)

        let hamlet = try XCTUnwrap(hamletStore)
        let closed = await app.closeWorkspace(hamlet)
        XCTAssertTrue(closed)
        await assertEventually { self.app.allWindows.count == 1 }
        await app.openWorkspace(url: URL(fileURLWithPath: shows[0]))
        await assertEventually { self.app.allWindows.count == 2 }
        let stillOff = await shown(off: true)
        XCTAssertTrue(stillOff, "opened again, it says so")

        try await crash()
        let back = await pump { self.presenter.detail.contains(loc("engine.alarm.back")) }
        XCTAssertTrue(back)
        let on = await shown(off: false)
        XCTAssertTrue(on, "the new engine hears OSC")
        XCTAssertTrue(app.allWindows.allSatisfy { $0.footer.overrideLabel.isHidden })
    }

    /// An unclean exit before this launch (the last engine was killed with an untitled workspace
    /// autosaved): the new engine's autosave is offered by the alarm, not by a modal, and restored
    /// from it on the operator's word.
    func testLaunchAfterAnUncleanExitOffersTheAutosavesWithoutAModal() async throws {
        try await runs.start()
        guard case .success(let made) = await runs.app.send({ .request(id: $0, .new) }),
            case .opened(let doc)? = made.data
        else { return XCTFail("new") }
        let url = runs.infoURL
        let bound = EngineClient(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) }, workspace: doc)
        bound.start()
        await assertEventually { bound.state == .connected }
        _ = await bound.send({ .command(id: $0, .renameWorkspace("Lost")) })
        try await runs.advance(31)  // past the 30 s autosave interval
        await runs.autosaved("Lost")
        bound.stop()
        try await runs.crash()

        try await launch()
        XCTAssertTrue(app.session.stores.isEmpty)
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        // A standard alert about recovering unsaved changes; the unclean end itself is not announced.
        XCTAssertEqual(presenter.shown.first?.title, loc("engine.alarm.recover"))
        XCTAssertEqual(presenter.kinds, [.recoveryOffer])
        XCTAssertFalse(
            presenter.shown.contains { $0.message.contains("quit cleanly") || $0.title.contains("quit cleanly") })
        XCTAssertTrue(alerts.log.isEmpty, "no modal by itself")
        XCTAssertFalse(supervisor.recoveryPending, "offered once")
        presenter.restore?()
        await assertEventually { self.alerts.log == ["autosave:Lost"] }
        await assertEventually { self.app.session.stores.values.contains { $0.model?.name == "Lost" } }
    }

    /// Flow: force quit with nothing autosaved → reopening raises no alert at all: the unclean end
    /// is a record in the log, not something the operator is asked about.
    func testLaunchAfterAnUncleanExitWithNoAutosaveShowsNothing() async throws {
        try await runs.start()
        try await runs.crash()

        try await launch()
        _ = await pump { !self.supervisor.recoveryPending }
        XCTAssertNotNil(alarm.offerTask, "the unclean end was seen")
        await alarm.offerTask?.value
        XCTAssertTrue(presenter.shown.isEmpty, "\(presenter.shown)")
        XCTAssertFalse(presenter.isVisible)
        XCTAssertNil(presenter.restore)
        XCTAssertTrue(alerts.log.isEmpty)
    }

    /// An autosave the operator dismissed with the alarm (an untitled workspace's that no window
    /// holds) is still offered from File > Recover Autosaves… later.
    func testADismissedAutosaveCanStillBeRecoveredFromTheMenu() async throws {
        try await runs.start()
        guard case .success(let made) = await runs.app.send({ .request(id: $0, .new) }),
            case .opened(let doc)? = made.data
        else { return XCTFail("new") }
        let url = runs.infoURL
        let bound = EngineClient(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) }, workspace: doc)
        bound.start()
        await assertEventually { bound.state == .connected }
        _ = await bound.send({ .command(id: $0, .renameWorkspace("Untitled one")) })
        try await runs.advance(31)
        await runs.autosaved("Untitled one")
        bound.stop()
        try await runs.crash()

        try await launch()
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        presenter.dismiss()
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log, ["autosave:Untitled one"])
        await assertEventually { self.app.allWindows.count == 1 }
        // Now a window holds it: nothing more to recover.
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log.last, "info:" + loc("recover.none"))
    }

    /// The alarm controller is built on `app.gatedAlerts`, as the app delegate does: in Show Mode
    /// "nothing to recover" is a log record, not an alert (NFR-10).
    func testRecoverNoticesAreQuietInShowMode() async throws {
        try await launch()
        try await openShows()
        let quiet = EngineAlarmController(
            session: app.session, supervisor: supervisor, presenter: presenter,
            alerts: { [unowned self] in app.gatedAlerts })
        let wc = try XCTUnwrap(app.allWindows.first)
        wc.setShowMode(true)
        await quiet.recoverAutosaves()
        XCTAssertTrue(alerts.log.isEmpty, "\(alerts.log)")
        XCTAssertTrue(wc.store.logEntries.contains { $0.message == loc("recover.none") })
    }

    func testRecoverAutosavesIsInTheFileMenuAndWaitsForTheEngine() throws {
        let file = MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.file") }
        let item = try XCTUnwrap(file?.items.first { $0.action == #selector(AppDelegate.recoverAutosaves(_:)) })
        let delegate = AppDelegate()  // its engine is never started here
        XCTAssertFalse(delegate.validateMenuItem(item), "nothing to ask while no engine is connected")
    }

    /// SM-07 after a crash: the new engine run opened the show afresh (not in Show Mode); the
    /// window still is, so the engine is told again.
    func testShowModeIsRestoredAfterTheEngineRestarts() async throws {
        try await launch()
        try await openShows()
        let wc = try XCTUnwrap(app.allWindows.first { $0.store === hamletStore })
        wc.setShowMode(true)
        await assertEventually { wc.store.document?.showMode == true }
        try await crash()
        // The old run's state holds until the drop is seen: wait for the new run's reattach.
        let back = await pump {
            self.presenter.detail.contains(loc("engine.alarm.back"))
                && self.app.windows.values.contains { $0 === wc } && wc.store.connectionState == .connected
                && wc.store.document?.showMode == true
        }
        XCTAssertTrue(back, "reattached and Show Mode sent again")
        XCTAssertTrue(wc.isShowMode)
        // The new engine says so itself: a fresh connection to the doc sees Show Mode.
        let doc = try XCTUnwrap(app.session.doc(of: wc.store))
        let url = runs.infoURL
        let check = EngineClient(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) }, workspace: doc)
        let mirror = WorkspaceStore(client: check)
        check.start()
        await assertEventually { mirror.document?.showMode == true }
        check.stop()
    }

    /// The new engine is told where the lists stood as it opens the show, so the first GO after a crash fires
    /// the cue that stood by.
    func testTheCueThatStoodByStandsByAfterTheEngineRestarts() async throws {
        try await launch()
        try await openShows()
        let store = try XCTUnwrap(hamletStore)
        let list = TestSnapshots.mainList
        let first = try XCTUnwrap(store.model?.cueLists.first { $0.id == list }?.cues.first?.id)
        let stood = try XCTUnwrap(store.playheads[list], "the GO of openShows moved the playhead on")
        XCTAssertNotEqual(stood, first)
        try await crash()
        let back = await pump {
            self.presenter.detail.contains(loc("engine.alarm.back")) && store.connectionState == .connected
        }
        XCTAssertTrue(back)
        await assertEventually { store.engineHeads[list] == stood && !store.isAwaitingTransport }
        XCTAssertEqual(store.playheads[list], stood)
        XCTAssertEqual(store.goList, list)
        guard case .success = await store.go(list: list) else { return XCTFail("go") }
        await assertEventually { !store.isAwaitingTransport && store.engineHeads[list] != stood }
        XCTAssertFalse(store.played.contains(first), "GO did not start the show from its top")
    }

    /// The engine dies after it took a click and before the app heard anything of it: the next one stands by on
    /// the cue clicked, and GO fires that one.
    func testACueClickedAsTheEngineDiesStandsByInTheNextOne() async throws {
        try await launch()
        try await openShows()
        let store = try XCTUnwrap(hamletStore)
        let wc = try XCTUnwrap(app.allWindows.first { $0.store === store })
        let list = TestSnapshots.mainList
        let stood = try XCTUnwrap(store.engineHeads[list])
        let clicked = TestSnapshots.group
        XCTAssertNotEqual(stood, clicked)
        await assertEventually { !store.isAwaitingTransport }

        tap.holdResults = true
        tap.holdRuntime = true
        wc.cueList.selectAsUser([clicked])
        await assertEventually("the engine took the click") {
            self.tap.heldResults { if case .transport(_, .setPlayhead) = $0 { return true } else { return false } } == 1
        }
        XCTAssertEqual(store.engineHeads[list], stood, "not heard yet")
        try await crash()
        await assertEventually { store.connectionState != .connected && !store.isAwaitingTransport }
        tap.holdResults = false
        tap.holdRuntime = false
        let back = await pump {
            self.presenter.detail.contains(loc("engine.alarm.back")) && store.connectionState == .connected
        }
        XCTAssertTrue(back)
        await assertEventually { store.engineHeads[list] == clicked }
        XCTAssertEqual(store.playheads[list], clicked)
        guard case .success = await store.go(list: list) else { return XCTFail("go") }
        try await advance(0.1)
        await assertEventually { store.cueStates[clicked]?.state.isActive == true }
        XCTAssertNotEqual(store.cueStates[stood]?.state, .running, "the cue before did not go")
    }

    /// The second engine goes as soon as it has opened the show, before the window is connected to it or just
    /// after: the third has the lists where they stood all the same.
    func testTheListsStandWhereTheyStoodAfterTwoEnginesGoOneAfterTheOther() async throws {
        try await launch()
        try await openShows()
        let store = try XCTUnwrap(hamletStore)
        let list = TestSnapshots.mainList
        let stood = try XCTUnwrap(store.playheads[list], "the GO of openShows moved the playhead on")
        XCTAssertNotEqual(stood, store.model?.cueLists.first { $0.id == list }?.cues.first?.id)
        let firstRun = app.session.runToken
        try await crash()
        let bound = await pump { self.app.session.runToken != firstRun && self.app.session.doc(of: store) != nil }
        XCTAssertTrue(bound)
        try await crash()
        let back = await pump {
            self.presenter.detail.contains(loc("engine.alarm.back")) && store.connectionState == .connected
        }
        XCTAssertTrue(back)
        await assertEventually { store.engineHeads[list] == stood }
        XCTAssertEqual(store.activeList, list)
        XCTAssertEqual(store.goList, list)
    }

    /// Its cues were deleted since the last save, so nothing stood by, and the crash took that edit with it:
    /// the list has its cues again and stands at the first, as in a show just opened. GO fires it.
    func testAListEmptiedSinceTheSaveStandsAtItsFirstCueAfterTheEngineRestarts() async throws {
        try await launch()
        try await openShows()
        let store = try XCTUnwrap(hamletStore)
        let list = TestSnapshots.mainList
        let cues = try XCTUnwrap(store.model?.cueLists.first { $0.id == list }?.cues.map(\.id))
        for cue in cues {
            guard case .success = await store.send(command: .removeCue(cue)) else { return XCTFail("remove") }
        }
        await assertEventually { store.engineHeads[list] == nil }
        try await crash()
        let back = await pump {
            self.presenter.detail.contains(loc("engine.alarm.back")) && store.connectionState == .connected
        }
        XCTAssertTrue(back)
        XCTAssertEqual(store.model?.cueLists.first { $0.id == list }?.cues.map(\.id), cues, "the edit was lost")
        XCTAssertEqual(store.engineHeads[list], intro)
        guard case .success = await store.go(list: list) else { return XCTFail("go") }
        try await advance(0.1)
        await assertEventually { store.cueStates[self.intro]?.state == .running }
    }

    /// SM-01 (QLab row 14): a workspace saved in Show Mode opens locked, as if the operator had
    /// just entered Show Mode; one saved in Edit Mode opens editable. Both files are opened by
    /// the real engine, which reads the mode from the file.
    func testAWorkspaceSavedInShowModeOpensInShowMode() async throws {
        try await launch()
        let savedInShowMode = try runs.show("Demo", named: "Saved In Show Mode")
        var file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: savedInShowMode, encoding: .utf8)))
        // A v7 file has no mode (the engine would drop one): the file is a v8 one.
        file.set("format_version", .int(8))
        file["workspace"]?.set("show_mode", .bool(true))
        try file.text().write(toFile: savedInShowMode, atomically: true, encoding: .utf8)
        let savedInEditMode = try runs.show("Demo", named: "Saved In Edit Mode")
        for path in [savedInShowMode, savedInEditMode] { _ = await app.session.open(path: path) }
        func window(_ name: String) -> WorkspaceWindowController? {
            app.allWindows.first { $0.store.model?.name == name }
        }
        await assertEventually {
            self.app.allWindows.count == 2 && self.app.session.stores.values.allSatisfy { $0.model != nil }
        }
        let locked = try XCTUnwrap(window("Saved In Show Mode"))
        let editable = try XCTUnwrap(window("Saved In Edit Mode"))

        await assertEventually { locked.isShowMode }
        XCTAssertFalse(editable.isShowMode)
        // What the operator sees: the footer's indicator, the title, the hidden cue-type row and
        // inspector, locked editing, and the same cue standing by as the editable copy shows.
        XCTAssertEqual(locked.footer.modeSwitch.selectedSegment, 1)
        XCTAssertEqual(editable.footer.modeSwitch.selectedSegment, 0)
        XCTAssertEqual(
            locked.window?.title, String(format: loc("window.main.title.showMode"), "Saved In Show Mode \u{2014} Main"))
        XCTAssertEqual(editable.window?.title, "Saved In Edit Mode \u{2014} Main")
        XCTAssertTrue(locked.cueToolbar.isHidden)
        XCTAssertFalse(locked.isVisible(.inspector))
        XCTAssertFalse(editable.cueToolbar.isHidden)
        XCTAssertTrue(locked.cueList.isEditLocked)
        XCTAssertFalse(editable.cueList.isEditLocked)
        XCTAssertTrue(locked.inspector.isLocked)
        XCTAssertTrue(locked.masthead.isLocked)
        XCTAssertNotEqual(locked.masthead.standbyField.stringValue, loc("masthead.standby.none"))
        XCTAssertEqual(locked.masthead.standbyField.stringValue, editable.masthead.standbyField.stringValue)
        XCTAssertEqual(locked.cueList.selectedIDs(), editable.cueList.selectedIDs())
        XCTAssertEqual(locked.store.document?.showMode, true)
        XCTAssertEqual(locked.store.document?.dirty, false, "opening in Show Mode is not an edit")
    }

    /// The crashed run's cues stopped with it: a window waiting to be reopened shows none playing.
    func testAWindowWaitingForItsShowShowsNoCuePlaying() async throws {
        try await launch()
        try await openShows()
        let store = try XCTUnwrap(hamletStore)
        XCTAssertTrue(store.cueStates.values.contains { $0.state.isActive }, "Intro is playing")
        try await crash()
        let alarmed = await pump { !self.presenter.shown.isEmpty }
        XCTAssertTrue(alarmed)
        XCTAssertFalse(store.cueStates.values.contains { $0.state.isActive })
        XCTAssertTrue(store.progress.isEmpty)
        let back = await pump { !self.app.session.isReattaching && store.connectionState == .connected }
        XCTAssertTrue(back, "reattached")
        XCTAssertFalse(store.cueStates.values.contains { $0.state.isActive }, "nothing plays in the new run")
    }

    /// Runs the new engine until it has answered the first reopen (the answer held by `tap`): moved
    /// on over a connection of its own, since the app's connections' answers are held.
    private func reopenAnswered() async throws {
        let url = runs.infoURL
        let direct = EngineClient(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) }, workspace: nil)
        direct.start()
        defer { direct.stop() }
        let ok = await eventually {
            guard direct.state == .connected else { return false }
            _ = await direct.send({ .request(id: $0, .advance(frames: 480)) })
            return self.tap.heldResults(of: \.opensADoc) >= 1
        }
        XCTAssertTrue(ok, "the new engine answered the first reopen")
    }

    /// File > New during a reattach: no waiting window can claim a new workspace, so it gets its
    /// window at once instead of when every detached window is rebound (#262).
    func testANewWorkspaceDuringAReattachGetsItsWindowAtOnce() async throws {
        try await launch()
        try await openShows()
        tap.holdResults = true  // the new engine's answers to the reopens are held
        try await crash()
        let waiting = await pump { self.app.session.detached.count == 2 && self.app.session.isReattaching }
        XCTAssertTrue(waiting)
        try await reopenAnswered()
        // The New waits behind the reopen whose answer is held (#499), then goes before the next one.
        tap.forgetSent()
        let making = Task { await app.newWorkspace() }
        for _ in 0..<100 { await Task.yield() }
        tap.holdResults = false
        tap.releaseResults()
        await making.value
        let docRequests = tap.sent.compactMap { m -> Request? in
            if case .request(_, let r) = m { return r } else { return nil }
        }.filter {
            switch $0 {
            case .new, .open, .openRecovery: return true
            default: return false
            }
        }
        XCTAssertEqual(docRequests.first, .new, "the New went before the remaining reopens")
        let done = await pump { self.app.windows.count == 3 && !self.app.session.isReattaching }
        XCTAssertTrue(done)
    }

    /// A window whose show is not reopened yet has no doc to close: Close beeps and it stays.
    func testAWindowWaitingForItsShowCannotBeClosed() async throws {
        try await launch()
        try await openShows()
        let store = try XCTUnwrap(hamletStore)
        var beeps = 0
        app.beep = { beeps += 1 }
        tap.holdResults = true  // the new engine's answers to the reopens are held
        try await crash()
        let waiting = await pump { self.app.session.detached.count == 2 && self.app.session.isReattaching }
        XCTAssertTrue(waiting)
        XCTAssertNil(app.session.doc(of: store))
        let closed = await app.closeWorkspace(store)
        XCTAssertFalse(closed, "it has no doc to close yet")
        XCTAssertEqual(beeps, 1)
        XCTAssertEqual(app.allWindows.count, 2, "the windows stay while they wait")
        tap.holdResults = false
        tap.releaseResults()
        let done = await pump { self.app.windows.count == 2 && !self.app.session.isReattaching }
        XCTAssertTrue(done)
    }

    func testTransportStillWorksWhileTheAlarmIsUp() async throws {
        try await launch()
        try await openShows()
        try await crash()
        let back = await pump { self.presenter.detail.contains(loc("engine.alarm.back")) }
        XCTAssertTrue(back)
        await assertEventually { self.app.session.stores.values.allSatisfy { $0.connectionState == .connected } }
        XCTAssertTrue(presenter.isVisible)
        let store = try XCTUnwrap(hamletStore)
        // The Fade after Intro stands by, as it did when the engine went: back to Intro.
        guard case .success = await store.transport(.setPlayhead(list: TestSnapshots.mainList, cue: intro)) else {
            return XCTFail("playhead")
        }
        guard case .success = await store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await advance(0.1)
        await assertEventually { store.cueStates[self.intro]?.state == .running }
        if case .failure(let e) = await app.panicAll() { XCTFail("\(e)") }
        try await advance(1)  // past the 0.5 s panic fade
        await assertEventually { store.cueStates[self.intro]?.state != .running }
    }

    /// A show whose autosave is newer than its file (left by a killed engine) asks first; Cancel
    /// opens nothing, Restore opens the autosave.
    func testOpeningAShowWithANewerAutosaveAsksFirst() async throws {
        try await runs.start()
        let b = try runs.show("Demo", named: "B")
        let c = try runs.show("Demo", named: "C")
        for path in [b, c] {
            let doc = try await runs.open(path)
            try await runs.rename(intro, in: doc, to: "Autosaved")
        }
        try await runs.advance(31)
        await runs.autosaved("B", "C")
        try await runs.crash()

        try await launch()
        // The launch's recovery scan (it finds B's and C's autosaves) holds the engine's document
        // worker; the app's open waits behind it (#499). Its offer means it is done.
        let scanned = await pump { self.presenter.restore != nil }
        XCTAssertTrue(scanned, "the launch offered the autosaves")
        presenter.dismiss()
        alerts.recoveryChoice = nil  // Cancel: nothing opens, no error
        await app.openWorkspace(url: URL(fileURLWithPath: b))
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("recoveryOffer") }, ["recoveryOffer:B"])
        XCTAssertTrue(alerts.errors.isEmpty)
        XCTAssertEqual(app.windows.count, 0)
        alerts.recoveryChoice = .restore
        await app.openWorkspace(url: URL(fileURLWithPath: c))
        await assertEventually { self.app.windows.count == 1 }
        let store = try XCTUnwrap(app.session.orderedStores.first?.store)
        await assertEventually { store.model?.cue(self.intro)?.name == "Autosaved" }
        XCTAssertEqual(store.document?.dirty, true, "the autosave was opened")
    }

    /// The offer to restore names the workspace as its window will be titled: after the file
    /// ("B"), not the name the show stores inside.
    func testTheRecoveryOfferNamesTheShowAfterItsFile() async throws {
        try await runs.start()
        let b = try runs.show("Demo", named: "B", storedName: "Untitled")
        let doc = try await runs.open(b)
        try await runs.rename(intro, in: doc, to: "Autosaved")
        try await runs.advance(31)
        await runs.autosaved("Untitled")  // listed by its stored name
        try await runs.crash()

        try await launch()
        let scanned = await pump { self.presenter.restore != nil }
        XCTAssertTrue(scanned, "the launch offered the autosaves")
        presenter.dismiss()
        alerts.recoveryChoice = nil
        await app.openWorkspace(url: URL(fileURLWithPath: b))
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("recoveryOffer") }, ["recoveryOffer:B"])
    }

    /// The crashed run left autosaves of B and C. Returns with the new run's launch scan sent and
    /// its answer held, so the engine's document request is still the app's to finish.
    private func relaunchWithScanInFlight() async throws {
        try await runs.start()
        for name in ["B", "C"] {
            let doc = try await runs.open(try runs.show("Demo", named: name))
            try await runs.rename(intro, in: doc, to: "Autosaved")
        }
        try await runs.advance(31)
        await runs.autosaved("B", "C")
        try await runs.crash()
        tap.holdResults = true
        try await launch()
        await assertEventually("the launch scan was sent") {
            self.tap.requestCount { if case .scanRecovery = $0 { return true } else { return false } } == 1
        }
    }

    private func openRequests() -> Int {
        tap.requestCount { if case .open = $0 { return true } else { return false } }
    }

    /// #499 (a): the engine restarted after a crash and the operator opens a show while the launch
    /// recovery scan is still under way: the show opens, with no error.
    func testOpeningAShowDuringTheLaunchRecoveryScanOpensItWithoutAnError() async throws {
        try await relaunchWithScanInFlight()
        let d = try runs.show("Demo", named: "D")
        let opening = Task { await app.openWorkspace(url: URL(fileURLWithPath: d)) }
        for _ in 0..<100 { await Task.yield() }
        XCTAssertEqual(openRequests(), 0, "the open waits for the scan's answer")
        tap.holdResults = false
        tap.releaseResults()
        await opening.value
        await assertEventually("the show's window opens") { self.app.windows.count == 1 }
        XCTAssertTrue(alerts.errors.isEmpty, "no error: \(alerts.errors)")
    }

    /// #499 (b): the same open, and the crashed run's autosaves are offered all the same.
    func testOpeningAShowDuringTheLaunchRecoveryScanStillOffersTheAutosaves() async throws {
        try await relaunchWithScanInFlight()
        let d = try runs.show("Demo", named: "D")
        let opening = Task { await app.openWorkspace(url: URL(fileURLWithPath: d)) }
        for _ in 0..<100 { await Task.yield() }
        XCTAssertEqual(openRequests(), 0, "the open is not sent while the scan is being answered")
        tap.holdResults = false
        tap.releaseResults()
        await opening.value
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered, "the crashed run's autosaves are offered")
        XCTAssertTrue(presenter.detail.contains(String(format: loc("engine.alarm.autosaves"), 2)), presenter.detail)
        XCTAssertEqual(app.windows.count, 1)
        XCTAssertTrue(alerts.errors.isEmpty)
    }

    /// #264: the engine dies while Hamlet has unsaved edits whose autosave is not newer than the
    /// file (the file changed since): the reopen sets it aside and the window comes back from the
    /// file. That autosave may be the only copy of the edits: the alarm offers it although Hamlet
    /// is open, labelled as set aside; once restored it is not offered again.
    func testASetAsideAutosaveOfAReopenedWorkspaceIsOffered() async throws {
        try await launch()
        try await openShows()
        let path = try XCTUnwrap(app.session.workspaces.first { $0.name == "Hamlet" }?.path)
        try await advance(31)
        await autosaved("Hamlet")  // Hamlet's edit is autosaved
        try await crash()
        try FileManager.default.setAttributes(
            [.modificationDate: Date().addingTimeInterval(3600)], ofItemAtPath: path)
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        XCTAssertTrue(presenter.detail.contains(String(format: loc("engine.alarm.editsLostSetAside"), "Hamlet")))
        XCTAssertFalse(presenter.detail.contains(String(format: loc("engine.alarm.editsLostOne"), "Hamlet")))
        XCTAssertEqual(hamletStore?.model?.cue(intro)?.name, "Intro", "the window came back from the file")
        presenter.restore?()
        await assertEventually { self.app.allWindows.count == 3 }
        XCTAssertEqual(alerts.log, ["setAsideAutosave:Hamlet"])
        await assertEventually {
            self.app.session.stores.values.contains { $0.model?.cue(self.intro)?.name == "Unsaved" }
        }
        // The window it opened in holds it now: nothing more to recover.
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log.last, "info:" + loc("recover.none"))
    }

    /// Hamlet came back from its file and its autosave was set aside; a Save As elsewhere
    /// afterwards does not put the autosave's edits in the window, so File > Recover Autosaves…
    /// still offers it. A time is not lineage.
    func testASetAsideAutosaveIsStillOfferedAfterASaveAs() async throws {
        try await launch()
        try await openShows()
        let path = try XCTUnwrap(app.session.workspaces.first { $0.name == "Hamlet" }?.path)
        try await advance(31)
        await autosaved("Hamlet")  // Hamlet's edit is autosaved
        try await crash()
        try FileManager.default.setAttributes(
            [.modificationDate: Date().addingTimeInterval(3600)], ofItemAtPath: path)
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        presenter.dismiss()
        let hamlet = try XCTUnwrap(hamletStore)
        let elsewhere = runs.folder.appendingPathComponent("elsewhere/Hamlet.openlab")
        try FileManager.default.createDirectory(
            at: elsewhere.deletingLastPathComponent(), withIntermediateDirectories: true)
        guard case .success = await hamlet.saveAs(path: elsewhere.path) else { return XCTFail("save as") }
        await assertEventually { hamlet.document?.path == elsewhere.path }
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("setAside") }, ["setAsideAutosave:Hamlet"])
    }

    /// The operator can delete a set-aside autosave from its prompt: declining the confirmation
    /// keeps it, confirming removes that file, and File > Recover Autosaves… then has nothing.
    func testDeletingASetAsideAutosaveFromItsPromptRemovesIt() async throws {
        try await launch()
        try await openShows()
        let path = try XCTUnwrap(app.session.workspaces.first { $0.name == "Hamlet" }?.path)
        try await advance(31)
        await autosaved("Hamlet")
        try await crash()
        try FileManager.default.setAttributes(
            [.modificationDate: Date().addingTimeInterval(3600)], ofItemAtPath: path)
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        presenter.dismiss()
        alerts.autosaveChoice = .delete

        alerts.confirmDelete = false
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("confirmDelete") }, ["confirmDelete:Hamlet"])
        guard case .success(let kept) = await app.session.scanRecovery() else { return XCTFail("scan") }
        XCTAssertEqual(kept.filter(\.stale).count, 1, "declined: the file stays")

        alerts.confirmDelete = true
        await alarm.recoverAutosaves()
        guard case .success(let left) = await app.session.scanRecovery() else { return XCTFail("scan") }
        XCTAssertTrue(left.filter(\.stale).isEmpty, "confirmed: the file is gone")
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log.last, "info:" + loc("recover.none"))
        XCTAssertTrue(alerts.errors.isEmpty, "\(alerts.errors)")
    }

    /// Crashed with B's edits autosaved; the alarm dismissed, then File > Recover Autosaves…
    private func recoverFromTheMenu(afterCrashOf path: String, spoil: () throws -> Void = {}) async throws {
        try await runs.start()
        let doc = try await runs.open(path)
        try await runs.rename(intro, in: doc, to: "Unsaved")
        try await runs.advance(31)
        await runs.autosaved("B")
        try await runs.crash()
        try spoil()
        try await launch(launchDefaults: prefs)
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        presenter.dismiss()
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log, ["autosave:B"])
        await assertEventually { self.app.allWindows.count == 1 }
    }

    /// The recovered workspace is B again, with unsaved changes: its media (relative to its folder)
    /// plays on GO, and it is among the files to reopen next launch.
    func testRecoverAutosavesBindsTheWorkspaceToItsShowFile() async throws {
        makePrefs(.restore)
        let path = try runs.show("Demo", named: "B")
        try await recoverFromTheMenu(afterCrashOf: path)
        let wc = try XCTUnwrap(app.allWindows.first)
        let store = wc.store
        // Late or lost: the largest gap between two checks (a stalled main actor shows as one long
        // gap) and when the model arrived, measured on the checks themselves.
        let uptime = { ProcessInfo.processInfo.systemUptime }
        let started = uptime()
        var lastCheck = started
        var largestGap = 0.0
        var modelAt: Double?
        let bound = await eventually {
            let now = uptime()
            largestGap = max(largestGap, now - lastCheck)
            lastCheck = now
            if modelAt == nil, store.model != nil { modelAt = now - started }
            return store.document?.path == path
        }
        if !bound {
            await settle()
            let holdsNow = store.document?.path == path
            let listed = app.session.workspaces.map { "\($0.doc) path=\($0.path ?? "nil")" }
            let waiting = await scheduler.waitingCount
            XCTFail(
                "the recovered workspace never got its show file within \(uptime() - started) s: "
                    + "holds after settle=\(holdsNow) largest gap between checks=\(largestGap) s "
                    + "model first seen after=\(modelAt.map { "\($0) s" } ?? "never") "
                    + "expected=\(path) document=\(String(describing: store.document)) "
                    + "client=\(store.client.state) model=\(store.model?.name ?? "nil") listed=\(listed) "
                    + "scheduler waiting=\(waiting)")
        }
        await assertEventually { wc.window?.isDocumentEdited == true }
        // The dot follows the store's document state, not only the engine's workspace list (which
        // can publish before the window exists).
        let clean = try JSONDecoder().decode(
            DocumentState.self,
            from: Data(#"{"path":"\#(path)","dirty":false,"can_undo":false,"can_redo":false}"#.utf8))
        _ = store.receive(.document(clean))
        XCTAssertFalse(wc.window?.isDocumentEdited ?? true)
        var dirty = clean
        dirty.dirty = true
        _ = store.receive(.document(dirty))
        XCTAssertTrue(wc.window?.isDocumentEdited ?? false)
        XCTAssertEqual(store.model?.cue(intro)?.name, "Unsaved", "the autosave's edits")
        try await advance(0.1)
        XCTAssertNil(store.problems[intro], "\(store.problems)")
        guard case .success = await store.go(list: TestSnapshots.mainList) else { return XCTFail("go") }
        try await advance(0.1)
        await assertEventually { store.cueStates[self.intro]?.state == .running }
        app.recordOpenWorkspaces()
        XCTAssertEqual(LaunchPreferences(defaults: prefs).openFiles, [path])
        // Its window holds that autosave now: nothing more to recover.
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log.last, "info:" + loc("recover.none"))
    }

    /// A damaged file is not written over by a plain Save: the recovered workspace is untitled, and
    /// its cue shows the media problem before any GO.
    func testRecoverAutosavesOfADamagedShowIsUntitledAndItsCueReportsItsMedia() async throws {
        makePrefs(.restore)
        let path = try runs.show("Demo", named: "B")
        try await recoverFromTheMenu(afterCrashOf: path) {
            try "{ corrupt".write(toFile: path, atomically: true, encoding: .utf8)
        }
        let store = try XCTUnwrap(app.allWindows.first?.store)
        await assertEventually { store.document != nil }
        XCTAssertNil(store.document?.path)
        XCTAssertEqual(store.model?.cue(intro)?.name, "Unsaved")
        await assertEventually {
            store.problems[self.intro]?.contains { $0.type == "media_missing" } == true
        }
        await assertEventually {
            store.warnings.contains { $0.type == "notice" && $0.json["code"]?.stringValue == "recovery_untitled" }
        }
        app.recordOpenWorkspaces()
        XCTAssertEqual(LaunchPreferences(defaults: prefs).openFiles, [])
    }

    /// An untitled window restored from B's autosave (B was damaged then), and B's own window open
    /// beside it under a fresh id. After a crash that autosave could bind to B: B's window gets its
    /// file, and the untitled window comes back untitled.
    func testAnUntitledWindowRestoredFromAShowsAutosaveDoesNotTakeThatShowsFileInAReattach() async throws {
        makePrefs(.restore)
        let path = try runs.show("Demo", named: "B")
        let good = try Data(contentsOf: URL(fileURLWithPath: path))
        try await recoverFromTheMenu(afterCrashOf: path) {
            try "{ corrupt".write(toFile: path, atomically: true, encoding: .utf8)
        }
        let untitled = try XCTUnwrap(app.allWindows.first?.store)
        await assertEventually { untitled.document != nil }
        XCTAssertNil(untitled.document?.path)
        // B is mended, older than its autosave.
        try good.write(to: URL(fileURLWithPath: path))
        try FileManager.default.setAttributes(
            [.modificationDate: Date(timeIntervalSince1970: 1_000)], ofItemAtPath: path)
        guard case .success = await app.session.open(path: path, recovery: .ignore) else {
            return XCTFail("open B")
        }
        await assertEventually { self.app.allWindows.count == 2 }

        try await crash()
        let back = await pump { self.presenter.detail.contains(loc("engine.alarm.back")) }
        XCTAssertTrue(back)
        await assertEventually { self.app.session.detached.isEmpty && !self.app.session.isReattaching }
        XCTAssertEqual(app.allWindows.count, 2, presenter.detail)
        XCTAssertFalse(
            presenter.detail.contains(String(format: loc("engine.alarm.failedOne"), "B", "")), presenter.detail)
        await assertEventually { self.app.allWindows.compactMap(\.store.document?.path) == [path] }
        await assertEventually { untitled.document != nil }
        XCTAssertNil(untitled.document?.path)
    }

    /// The operator chose the saved file over an autosave and edited it; the engine died before
    /// those edits had an autosave. The reattach must not bring back the autosave turned down (the
    /// window would hold, and fire, cues it never showed, and a Save would write them over the file).
    func testAReattachDoesNotRestoreAnAutosaveTheOperatorTurnedDown() async throws {
        let path = try runs.show("Demo", named: "B")
        try await runs.start()
        let doc = try await runs.open(path)
        try await runs.rename(intro, in: doc, to: "Turned down")
        try await runs.advance(31)
        await runs.autosaved("B")
        try await runs.crash()

        try await launch()
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        presenter.dismiss()
        alerts.recoveryChoice = .ignore
        await app.openWorkspace(url: URL(fileURLWithPath: path))
        await assertEventually { self.app.allWindows.first?.store.model?.cue(self.intro)?.name == "Intro" }
        let store = try XCTUnwrap(app.allWindows.first?.store)
        guard case .success = await store.send(command: .setProperty(intro, .name("Edited"))) else {
            return XCTFail("edit")
        }
        await assertEventually { store.document?.dirty == true }

        try await crash()
        let back = await pump { self.presenter.detail.contains(loc("engine.alarm.back")) }
        XCTAssertTrue(back)
        await assertEventually { store.connectionState == .connected && !self.app.session.isReattaching }
        XCTAssertEqual(store.model?.cue(intro)?.name, "Intro", "the saved file, not the autosave turned down")
        XCTAssertEqual(store.document?.dirty, false)
        XCTAssertTrue(
            presenter.detail.contains(String(format: loc("engine.alarm.editsLostOne"), "B")), presenter.detail)
        XCTAssertFalse(
            presenter.detail.contains(String(format: loc("engine.alarm.restoredOne"), "B")), presenter.detail)
    }

    /// An untitled window restored from B's autosave and autosaved since comes back from its own
    /// autosave, even when file times make the one it was restored from look newer.
    func testAReattachOfAnUntitledWindowPrefersItsOwnAutosave() async throws {
        makePrefs(.restore)
        let path = try runs.show("Demo", named: "B")
        try await recoverFromTheMenu(afterCrashOf: path) {
            try "{ corrupt".write(toFile: path, atomically: true, encoding: .utf8)
        }
        let store = try XCTUnwrap(app.allWindows.first?.store)
        await assertEventually { store.model?.cue(self.intro)?.name == "Unsaved" }
        let id = try XCTUnwrap(store.model?.id.raw)
        guard case .success = await store.send(command: .setProperty(intro, .name("Own edit"))) else {
            return XCTFail("edit")
        }
        try await advance(31)
        let recovery = runs.support.appendingPathComponent("openLab/Recovery")
        let own = recovery.appendingPathComponent("\(id).openlab")
        await assertEventually { FileManager.default.fileExists(atPath: own.path) }
        // The autosave it was restored from now looks newer.
        let names = try FileManager.default.contentsOfDirectory(atPath: recovery.path)
        let hashed = try XCTUnwrap(names.first { $0.hasPrefix("\(id)-") })
        try FileManager.default.setAttributes(
            [.modificationDate: Date().addingTimeInterval(3600)],
            ofItemAtPath: recovery.appendingPathComponent(hashed).path)

        try await crash()
        let back = await pump { self.presenter.detail.contains(loc("engine.alarm.back")) }
        XCTAssertTrue(back)
        await assertEventually { store.connectionState == .connected && !self.app.session.isReattaching }
        XCTAssertEqual(store.model?.cue(intro)?.name, "Own edit")
        XCTAssertNil(store.document?.path)
    }

    /// B and a Finder copy of it share a workspace id; the copy's autosave (another path, so
    /// another path hash) is offered from File > Recover Autosaves… while B is open, and B's own
    /// autosave, which its window holds, is not.
    func testAnotherCopysAutosaveIsOfferedWhileThatWorkspaceIsOpenAndItsOwnIsNot() async throws {
        let bPath = try runs.show("Demo", named: "B")
        let copy = runs.folder.appendingPathComponent("shows/Copy/Copy.openlab")
        try FileManager.default.createDirectory(at: copy.deletingLastPathComponent(), withIntermediateDirectories: true)
        var file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: bPath, encoding: .utf8)))
        file["workspace"]?.set("name", .string("Copy"))  // the same workspace id
        try file.text().write(to: copy, atomically: true, encoding: .utf8)
        // An earlier run edited the copy and died with its autosave written.
        try await runs.start()
        let copyDoc = try await runs.open(copy.path)
        try await runs.rename(intro, in: copyDoc, to: "Edited copy")
        try await runs.advance(31)
        await runs.autosaved("Copy")
        try await runs.crash()

        try await launch()
        // The launch's recovery scan holds the engine's document worker: the app's open waits behind
        // it (#499). Its offer means it is done.
        let scanned = await pump { self.presenter.restore != nil }
        XCTAssertTrue(scanned, "the launch offered the copy's autosave")
        let opened = await app.session.open(path: bPath)
        guard case .success(let bDoc) = opened else { return XCTFail("open B: \(opened)") }
        await assertEventually("B's window: stores \(app.session.stores.keys.sorted { $0.raw < $1.raw }), bDoc \(bDoc)")
        {
            self.app.session.stores[bDoc]?.model?.name == "B"
        }
        let b = try XCTUnwrap(
            app.session.stores[bDoc],
            "stores \(app.session.stores.map { "\($0.key) \($0.value.model?.name ?? "-")" }) detached \(app.session.detached.count) reattaching \(app.session.isReattaching)"
        )
        guard case .success = await b.send(command: .setProperty(intro, .name("Edited B"))) else {
            return XCTFail("edit B")
        }
        try await advance(31)
        await autosaved("B")  // B's own autosave is written
        // Both autosaves are there, under one workspace id and two path hashes.
        guard case .success(let ok) = await app.session.appClient.send({ .request(id: $0, .scanRecovery) }),
            case .recoveryEntries(let entries)? = ok.data
        else { return XCTFail("scan_recovery") }
        let id = try XCTUnwrap(b.model?.id)
        XCTAssertEqual(Set(entries.filter { $0.workspaceId == id }.map(\.showName)), ["Copy", "B"])
        alerts.restoreAutosaves = false
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("autosave") || $0.hasPrefix("setAside") }, ["autosave:Copy"])
    }

    // MARK: Launch behaviour

    private var prefs: UserDefaults!

    /// A preference suite of this test's own, set to `behavior`.
    private func makePrefs(_ behavior: LaunchBehavior? = nil) {
        let name = "openlab-launch-\(UUID().uuidString)"
        prefs = UserDefaults(suiteName: name)
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: name) }
        if let behavior { prefs.set(behavior.rawValue, forKey: "launch-behavior") }
    }

    private var delegate: AppDelegate?

    /// The app started as the system starts it: the delegate's launch, on a real engine run (an
    /// engine already running is attached to), until the launch choice has been carried out.
    /// `opening`: show files the system hands over as it starts the app (a double-click in Finder).
    private func startApp(opening: [URL] = [], duringStart: (() -> Void)? = nil) async throws {
        let support = runs.support
        processes = SystemEngineProcesses(
            infoURL: runs.infoURL, watchStderr: false,
            arguments: TestEngineOptions(clock: .stepped, appSupport: support).engineArguments, watchStdin: true)
        let processes = processes!
        let session = EngineSession(transport: tap, infoProvider: { processes.readInfo() }, scheduler: scheduler)
        supervisor = EngineSupervisor(processes: processes, session: session, scheduler: ImmediateScheduler())
        let supervisor = supervisor!
        let delegate = AppDelegate(
            launch: AppLaunch(
                runningFirst: { nil }, makeEngine: { (session, supervisor) }, installMenu: { _ in },
                activation: HandOverActivation(cooperative: false) { _ in }, terminate: {},
                launchDefaults: prefs))
        self.delegate = delegate
        app = delegate.appController
        alerts = ScriptedAlerts()
        app.alerts = alerts
        app.recentURLs = { [] }
        alarm = delegate.alarmController
        delegate.applicationWillFinishLaunching(Notification(name: NSApplication.willFinishLaunchingNotification))
        if !opening.isEmpty { delegate.application(NSApplication.shared, open: opening) }
        delegate.applicationDidFinishLaunching(Notification(name: NSApplication.didFinishLaunchingNotification))
        // What the operator does before the engine has connected.
        duringStart?()
        let wanted = LaunchPreferences(defaults: prefs).behavior == .launcher
        XCTAssertEqual(launcherShown, wanted, "the launcher shows at once only when it is the choice")
        let up = await pump { session.connectionState == .connected && !self.app.launching }
        XCTAssertTrue(up, "the app reached the engine and carried out the launch choice")
    }

    /// Quit as the operator does (nothing unsaved): the engine ends with the app.
    private func quit() async throws {
        guard case .success(let info) = processes.readInfo() else { return XCTFail("no engine.json") }
        let quit = await app.prepareToQuit()
        XCTAssertTrue(quit)
        await assertEventually("the engine ended with the app") { !self.processes.isEngine(info.pid) }
        app.closeAllWindows()
        app.session.stop()
    }

    private func openNames() -> [String] {
        app.allWindows.compactMap { $0.store.model?.name }.sorted()
    }

    private var launcherShown: Bool { app.launcher.window?.isVisible == true }

    /// Saved workspaces A and B, open.
    private func openTwo() async throws -> [String] {
        let paths = [try runs.show("Demo", named: "A"), try runs.show("Demo", named: "B")]
        for path in paths { await app.openWorkspace(url: URL(fileURLWithPath: path)) }
        await assertEventually { self.openNames() == ["A", "B"] }
        return paths
    }

    func testDefaultIsTheLauncher() async throws {
        makePrefs()
        try await startApp()
        XCTAssertTrue(launcherShown)
        XCTAssertTrue(app.allWindows.isEmpty)
    }

    /// Checklist: No workspace open, three recent shows, launch preference "show the launcher" → app
    /// starts → the launcher lists the three shows newest first (name plus folder), with New and Open
    /// buttons and the app version; nothing else is open.
    func testTheLauncherAtStartListsThreeRecentsNewestFirstWithNewOpenAndTheVersion() async throws {
        makePrefs(.launcher)
        let urls = ["Hamlet", "Lear", "Macbeth"].map { URL(fileURLWithPath: "/Shows/Season/\($0).openlab") }
        try await startApp {
            self.app.recentURLs = { urls }
            self.app.recentExists = { _ in true }
        }
        XCTAssertTrue(launcherShown)
        XCTAssertTrue(app.allWindows.isEmpty, "nothing else is open")
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Hamlet", "Lear", "Macbeth"])
        let root = try XCTUnwrap(app.launcher.window?.contentView)
        let table = app.launcher.recentsTable
        for (i, name) in ["Hamlet", "Lear", "Macbeth"].enumerated() {
            let cell = try XCTUnwrap(table.view(atColumn: 0, row: i, makeIfNecessary: true))
            XCTAssertEqual(launcherTexts(cell), [name, "/Shows/Season"])
        }
        let shown = launcherTexts(root)
        XCTAssertTrue(shown.contains { $0.hasPrefix(loc("launcher.new")) })
        XCTAssertTrue(shown.contains { $0.hasPrefix(loc("launcher.open")) })
        XCTAssertTrue(shown.contains(String(format: loc("launcher.version"), LauncherWindowController.version)))
    }

    /// Checklist: App just started, engine still starting → the launcher is already visible; New, Open
    /// and recents show a clear "starting" state (disabled with a visible reason); once the engine is
    /// ready they become usable with no further action; a click made while starting is not lost or
    /// doubled.
    func testTheLauncherIsVisibleWhileTheEngineStartsDisabledWithAReasonThenUsable() async throws {
        makePrefs(.launcher)
        let url = URL(fileURLWithPath: try runs.show("Demo", named: "Early"))
        var seen: [String] = []
        var disabled = false
        try await startApp {
            self.app.recentURLs = { [url] }
            self.app.reloadLauncher()
            XCTAssertTrue(self.launcherShown, "visible before the engine answers")
            let launcher = self.app.launcher
            let root = launcher.window?.contentView ?? NSView()
            seen = launcherTexts(root)
            disabled =
                [AX.launcherNew, AX.launcherOpen].allSatisfy { id in
                    (self.view(id, in: root) as? NSButton)?.isEnabled == false
                } && !launcher.recentsTable.isEnabled
            // Return on the list and a click on New do nothing yet.
            launcher.openSelected()
            (self.view(AX.launcherNew, in: root) as? NSButton)?.performClick(nil)
        }
        XCTAssertTrue(seen.contains(loc("launcher.starting")), "\(seen)")
        XCTAssertTrue(seen.contains(loc("launcher.starting.detail")))
        XCTAssertTrue(disabled)
        await settle()
        XCTAssertTrue(app.allWindows.isEmpty, "the starting clicks did nothing: not queued and doubled later")
        XCTAssertEqual(app.launcher.engineState, .ready)
        let root = try XCTUnwrap(app.launcher.window?.contentView)
        XCTAssertEqual((view(AX.launcherNew, in: root) as? NSButton)?.isEnabled, true)
        XCTAssertEqual((view(AX.launcherOpen, in: root) as? NSButton)?.isEnabled, true)
        XCTAssertTrue(app.launcher.recentsTable.isEnabled)
        XCTAssertFalse(launcherTexts(root).contains(loc("launcher.starting")))
        (view(AX.launcherNew, in: root) as? NSButton)?.performClick(nil)
        await assertEventually { self.app.allWindows.count == 1 }
        await settle()
        XCTAssertEqual(app.allWindows.count, 1, "one workspace")
    }

    /// Checklist: Engine fails to start → the launcher says so plainly and what to do next instead of
    /// staying blank or showing an enabled-looking New.
    func testTheLauncherSaysThePlainReasonWhenTheEngineDoesNotStartAndRecoversWhenItAnswers() async throws {
        makePrefs(.launcher)
        try await startApp()
        let supervisor = try XCTUnwrap(supervisor)
        let launcher = app.launcher
        let root = try XCTUnwrap(launcher.window?.contentView)
        // Each reason is shown as the supervisor words it, with no advice added on top: the
        // crash-loop text says openLab tries again, the unkillable one says to restart the
        // computer, and a spawn error says to quit and reopen.
        let reasons = [
            loc("engine.alarm.crashLoop"), loc("engine.alarm.unkillable"),
            EngineSupervisor.spawnFailedText(ENOENT),
        ]
        XCTAssertTrue(
            reasons[2].contains(loc("engine.alarm.spawnCause.missing")), "the cause is in words: \(reasons[2])")
        XCTAssertTrue(reasons[2].contains("(error 2)"), "the code stays as the detail")
        for reason in reasons {
            supervisor.alarms.send(.cannotStart(reason))
            let shown = launcherTexts(root)
            XCTAssertTrue(shown.contains(loc("launcher.failed")))
            // D13: the title says what it means for the operator, not the reason again, and shows
            // whole at the launcher's least size.
            launcher.window?.setContentSize(LauncherWindowController.leastSize)
            root.layoutSubtreeIfNeeded()
            func walk(_ v: NSView) -> [NSView] { [v] + v.subviews.flatMap(walk) }
            let title = try XCTUnwrap(
                walk(root).compactMap { $0 as? NSTextField }.first { $0.stringValue == loc("launcher.failed") })
            XCTAssertLessThanOrEqual(title.intrinsicContentSize.width, title.frame.width + 1, "the title is cut")
            XCTAssertFalse(reason.contains(loc("launcher.failed")))
            XCTAssertTrue(shown.contains(reason), "\(shown)")
            let advice = loc("engine.alarm.spawnFailed").components(separatedBy: ". ").last ?? "-"
            XCTAssertEqual(
                shown.contains { $0.contains(advice) }, reason.contains(advice), "advice only where it fits: \(reason)")
            for id in [AX.launcherNew, AX.launcherOpen] {
                XCTAssertEqual((view(id, in: root) as? NSButton)?.isEnabled, false, id)
            }
            XCTAssertFalse(launcher.recentsTable.isEnabled)
        }
        // An engine that is being replaced reads as starting; one that answers, as ready.
        supervisor.alarms.send(.startTimedOut)
        XCTAssertEqual(launcher.engineState, .starting)
        supervisor.ready.send()
        XCTAssertEqual(launcher.engineState, .ready)
        XCTAssertEqual((view(AX.launcherNew, in: root) as? NSButton)?.isEnabled, true)
    }

    private func view(_ id: String, in root: NSView) -> NSView? {
        if root.accessibilityIdentifier() == id { return root }
        for sub in root.subviews { if let hit = view(id, in: sub) { return hit } }
        return nil
    }

    func testRestoreReopensWhatWasOpen() async throws {
        makePrefs(.restore)
        try await startApp()
        _ = try await openTwo()
        try await quit()
        try await startApp()
        await assertEventually("both reopen") { self.openNames() == ["A", "B"] }
        XCTAssertFalse(launcherShown, "no launcher appears")
        XCTAssertTrue(app.allWindows.allSatisfy { $0.window?.isVisible == true })
        // Restoring only opens: nothing plays and no dialog came up.
        XCTAssertTrue(app.session.stores.values.allSatisfy { $0.cueStates.values.allSatisfy { !$0.state.isActive } })
        XCTAssertTrue(alerts.errors.isEmpty)
    }

    func testClosedWorkspacesAreNotRestored() async throws {
        makePrefs(.restore)
        try await startApp()
        _ = try await openTwo()
        let b = try XCTUnwrap(app.session.orderedStores.first { $0.store.model?.name == "B" }?.doc)
        let closed = await app.closeWorkspace(b)
        XCTAssertTrue(closed)
        try await quit()
        try await startApp()
        await assertEventually { self.openNames() == ["A"] }
        XCTAssertFalse(launcherShown)
    }

    func testAMissingFileIsReportedAndTheOtherStillOpens() async throws {
        makePrefs(.restore)
        try await startApp()
        let paths = try await openTwo()
        try await quit()
        try FileManager.default.removeItem(atPath: paths[0])
        try await startApp()
        await assertEventually { self.openNames() == ["B"] }
        XCTAssertTrue(alerts.errors.isEmpty, "no dialog: \(alerts.errors)")
        let window = try XCTUnwrap(app.allWindows.first)
        await assertEventually("the footer says which file did not open") {
            window.footer.noticeLabel.stringValue.contains("“A”")
        }
        XCTAssertTrue(window.store.logEntries.contains { $0.level == .error && $0.message.contains("“A”") })
        XCTAssertFalse(launcherShown)
    }

    func testARestoredWorkspaceSavedInShowModeOpensInShowMode() async throws {
        makePrefs(.restore)
        let path = try runs.show("Demo", named: "Live")
        var file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: path, encoding: .utf8)))
        file.set("format_version", .int(8))
        file["workspace"]?.set("show_mode", .bool(true))
        try file.text().write(toFile: path, atomically: true, encoding: .utf8)
        try await startApp()
        await app.openWorkspace(url: URL(fileURLWithPath: path))
        await assertEventually { self.app.allWindows.first?.isShowMode == true }
        try await quit()
        try await startApp()
        await assertEventually("it reopens in Show Mode") {
            self.app.allWindows.count == 1 && self.app.allWindows[0].isShowMode
        }
        XCTAssertFalse(launcherShown)
    }

    func testALaunchToAnEngineAlreadyRunningAShowOpensNothingBeside() async throws {
        makePrefs(.newBlank)
        try await runs.start()
        _ = try await runs.open(try runs.show("Demo", named: "Live"))
        try await startApp()
        await assertEventually("the running show has its window") { self.openNames() == ["Live"] }
        await settle()
        XCTAssertEqual(openNames(), ["Live"], "no blank workspace in front of the show")
        XCTAssertFalse(launcherShown)
        XCTAssertEqual(app.session.workspaces.count, 1)
    }

    func testAnIdleEngineWithNoWorkspacesStillGetsTheLaunchChoice() async throws {
        makePrefs(.newBlank)
        try await runs.start()
        try await startApp()
        await assertEventually("the blank workspace opens") { self.app.allWindows.count == 1 }
        XCTAssertFalse(launcherShown)
    }

    /// The list to reopen is [A, B]: A saved in Show Mode (or Edit Mode), B with an autosave newer
    /// than its file. The engine that held them has crashed; the app is up, the launch choice not
    /// yet carried out and the alarm's offer made.
    @discardableResult
    private func launchWithAnAutosaveAfterAWorkspace(showMode: Bool) async throws -> (a: String, b: String) {
        makePrefs(.restore)
        try await runs.start()
        let b = try runs.show("Demo", named: "B")
        let doc = try await runs.open(b)
        try await runs.rename(intro, in: doc, to: "Autosaved")
        try await runs.advance(31)
        await runs.autosaved("B")
        try await runs.crash()
        let a = try runs.show("Demo", named: "A")
        var file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: a, encoding: .utf8)))
        file.set("format_version", .int(8))
        file["workspace"]?.set("show_mode", .bool(showMode))
        try file.text().write(toFile: a, atomically: true, encoding: .utf8)
        LaunchPreferences(defaults: prefs).openFiles = [a, b]
        try await launch(launchDefaults: prefs)
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        return (a, b)
    }

    /// Carries out the launch choice with B's answer held until A's window knows its mode, however
    /// long that takes: what the prompt's check finds does not depend on the bounded wait.
    private func restoreOnceTheFirstWindowKnowsItsMode() async throws {
        tap.holdResults = true
        let restore = Task { await self.app.applyLaunchBehavior() }
        // B's open is sent only after A's has made its window, so this releases A's answer and not B's.
        await assertEventually("A's window opens") {
            if self.app.allWindows.isEmpty { self.tap.releaseResults() }
            return !self.app.allWindows.isEmpty
        }
        let window = try XCTUnwrap(app.allWindows.first)
        await assertEventually("A's snapshot arrives") { window.store.document != nil }
        tap.holdResults = false
        tap.releaseResults()
        await restore.value
    }

    private var restorePrompts: [String] { alerts.log.filter { $0.hasPrefix("recoveryOffer") } }

    /// B stays closed and the footer and the log tell the operator how to reach its autosave.
    private func assertToldToRecover(
        _ window: WorkspaceWindowController, file: StaticString = #filePath, line: UInt = #line
    ) {
        let expected = String(format: loc("error.restoreAutosave"), "B")
        XCTAssertEqual(window.footer.noticeLabel.stringValue, expected, file: file, line: line)
        XCTAssertTrue(window.store.logEntries.contains { $0.message == expected }, file: file, line: line)
    }

    func testARestoreNeverRaisesAModalOverAWindowInShowMode() async throws {
        try await launchWithAnAutosaveAfterAWorkspace(showMode: true)
        try await restoreOnceTheFirstWindowKnowsItsMode()
        let window = try XCTUnwrap(app.allWindows.first)
        XCTAssertTrue(window.isShowMode)
        XCTAssertEqual(restorePrompts, [], "no modal in Show Mode")
        XCTAssertEqual(app.allWindows.count, 1, "B stays closed, with its autosave")
        assertToldToRecover(window)
    }

    func testARestorePromptsOnceEveryWindowIsKnownToBeInEditMode() async throws {
        try await launchWithAnAutosaveAfterAWorkspace(showMode: false)
        alerts.recoveryChoice = .restore
        try await restoreOnceTheFirstWindowKnowsItsMode()
        XCTAssertEqual(restorePrompts.count, 1, "the same prompt a manual Open gives")
        await assertEventually { self.openNames() == ["A", "B"] }
    }

    /// A's snapshot is later than any wait (a big show, a loaded machine), so its mode is unknown
    /// when B's autosave is found: no modal may come up under which A could enter Show Mode.
    func testASlowSnapshotRaisesNoRestorePromptAndLosesNothing() async throws {
        let paths = try await launchWithAnAutosaveAfterAWorkspace(showMode: true)
        tap.holdSnapshots = true
        await app.applyLaunchBehavior()

        let window = try XCTUnwrap(app.allWindows.first)
        XCTAssertNil(window.store.document, "the snapshot is still held")
        XCTAssertEqual(restorePrompts, [], "no modal while a window's mode is unknown")
        XCTAssertEqual(app.allWindows.count, 1, "B stays closed, with its autosave")
        assertToldToRecover(window)
        // Offered from the menu even now; the operator leaves it for later.
        alerts.restoreAutosaves = false
        await alarm.recoverAutosaves()
        XCTAssertEqual(alerts.log, ["autosave:B"])

        tap.holdSnapshots = false
        tap.releaseResults()
        await assertEventually("A comes up in Show Mode") { window.isShowMode && window.store.model?.name == "A" }
        XCTAssertEqual(restorePrompts, [], "the snapshot's arrival raises nothing either")
        assertToldToRecover(window)

        // The route the notice names: bound to B's file, so its relative media plays and it reopens next launch.
        alerts.recoveryChoice = .restore
        await app.openWorkspace(url: URL(fileURLWithPath: paths.b))
        XCTAssertEqual(restorePrompts, ["recoveryOffer:B"], "the prompt comes when the operator asks")
        await assertEventually { self.openNames() == ["A", "B"] }
        let b = try XCTUnwrap(app.allWindows.first { $0.store.model?.name == "B" })
        await assertEventually("B has the autosave's edit") {
            b.store.model?.cue(self.intro)?.name == "Autosaved"
        }
        await assertEventually("B is bound to its file") { b.store.document?.path == paths.b }
        XCTAssertTrue(window.isShowMode)
        XCTAssertTrue(alerts.errors.isEmpty, "\(alerts.errors)")
    }

    func testACancelledQuitKeepsTheListOfFilesToReopen() async throws {
        makePrefs(.restore)
        try await startApp()
        let paths = try await openTwo()
        try await quit()
        try await startApp()
        await assertEventually { self.openNames() == ["A", "B"] }
        let b = try XCTUnwrap(app.session.orderedStores.first { $0.store.model?.name == "B" }?.doc)
        let closed = await app.closeWorkspace(b)
        XCTAssertTrue(closed)
        let a = try XCTUnwrap(app.session.orderedStores.first?.store)
        _ = await a.send(command: .setProperty(intro, .name("Edited")))
        await assertEventually { a.document?.dirty == true }
        alerts.saveChoices = [.cancel]
        let quit = await app.prepareToQuit()
        XCTAssertFalse(quit)
        XCTAssertEqual(LaunchPreferences(defaults: prefs).openFiles, paths)
    }

    func testAQuitWithTheEngineNotReachedKeepsTheListOfFilesToReopen() async throws {
        makePrefs(.restore)
        LaunchPreferences(defaults: prefs).openFiles = ["/Shows/Hamlet.openlab"]
        let session = EngineSession(
            transport: tap, infoProvider: { .failure(.missing) }, scheduler: ManualScheduler())
        let unreached = AppController(session: session, scheduler: ManualScheduler(), launchDefaults: prefs)
        unreached.alerts = ScriptedAlerts()
        let quit = await unreached.prepareToQuit()
        XCTAssertTrue(quit)
        XCTAssertEqual(LaunchPreferences(defaults: prefs).openFiles, ["/Shows/Hamlet.openlab"])
    }

    func testAnUntitledWorkspaceSavedAtTheQuitPromptIsReopenedNextTime() async throws {
        makePrefs(.restore)
        try await startApp()
        await app.newWorkspace()
        await assertEventually { self.app.allWindows.count == 1 && self.app.session.stores.values.first?.model != nil }
        let store = try XCTUnwrap(app.session.orderedStores.first?.store)
        _ = await store.send(command: .renameWorkspace("Edited"))
        await assertEventually { store.document?.dirty == true }
        let target = URL(fileURLWithPath: runs.folder.appendingPathComponent("Saved At Quit.openlab").path)
        app.pickSaveURL = { _, _ in SaveTarget(url: target) }
        alerts.saveChoices = [.save]
        // The save's reply can overtake the message that gives the store its path: hold it so it always does.
        tap.holdDocument = true
        try await quit()
        XCTAssertEqual(LaunchPreferences(defaults: prefs).openFiles, [target.path])
    }

    func testTheAutosaveOfferAtLaunchSkipsAWorkspaceTheLaunchChoiceReopened() async throws {
        makePrefs(.restore)
        try await runs.start()
        let b = try runs.show("Demo", named: "B")
        let c = try runs.show("Demo", named: "C")
        for path in [b, c] {
            let doc = try await runs.open(path)
            try await runs.rename(intro, in: doc, to: "Autosaved")
        }
        try await runs.advance(31)
        await runs.autosaved("B", "C")
        try await runs.crash()
        LaunchPreferences(defaults: prefs).openFiles = [b]

        try await launch(launchDefaults: prefs)
        let offered = await pump { self.presenter.restore != nil }
        XCTAssertTrue(offered)
        alerts.recoveryChoice = .restore  // the launch choice's own prompt for B
        await app.applyLaunchBehavior()
        await assertEventually { self.openNames() == ["B"] }
        alarm.refreshOffer()
        XCTAssertTrue(
            presenter.detail.contains(loc("engine.alarm.autosaves.one")),
            "the alarm counts what is left after the launch choice: \(presenter.detail)")
        presenter.restore?()
        await assertEventually("C is opened from the alarm") { self.openNames() == ["B", "C"] }
        await settle()
        XCTAssertEqual(openNames(), ["B", "C"], "B is not opened a second time")
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("autosave:") }, ["autosave:C"])
    }

    func testAFailedRestoreWithNoWorkspaceIsShownOnTheLauncher() async throws {
        makePrefs(.restore)
        LaunchPreferences(defaults: prefs).openFiles = [runs.folder.appendingPathComponent("gone.openlab").path]
        try await startApp()
        XCTAssertTrue(app.allWindows.isEmpty)
        XCTAssertTrue(launcherShown)
        let notice = app.launcher.noticeLabel
        XCTAssertFalse(notice.isHidden)
        XCTAssertTrue(notice.stringValue.contains("“gone”"), notice.stringValue)
    }

    func testAShowOpenedFromFinderOpensOnceTheEngineIsUpAndALaterOneAtOnce() async throws {
        makePrefs(.newBlank)
        let a = URL(fileURLWithPath: try runs.show("Demo", named: "A"))
        let b = URL(fileURLWithPath: try runs.show("Demo", named: "B"))
        try await startApp(opening: [a])
        await assertEventually { self.openNames() == ["A"] }
        await settle()
        XCTAssertEqual(openNames(), ["A"], "the show that was asked for, and no blank workspace beside it")
        try XCTUnwrap(delegate).application(NSApplication.shared, open: [b, URL(fileURLWithPath: "/tmp/notes.txt")])
        await assertEventually { self.openNames() == ["A", "B"] }
    }

    /// #754: Cmd-N the moment the app opens, before it has an engine → no error; the new workspace
    /// opens once the engine is ready.
    func testNewWorkspaceAskedForBeforeTheEngineIsConnectedOpensOnceItIsReadyWithNoError() async throws {
        makePrefs(.launcher)
        try await startApp {
            XCTAssertNotEqual(self.app.session.connectionState, .connected)
            Task { await self.app.newWorkspace() }
        }
        await assertEventually("the new workspace opens") { self.app.allWindows.count == 1 }
        await settle()
        XCTAssertEqual(app.allWindows.count, 1)
        XCTAssertEqual(alerts.errors, [], "no error alert")
        XCTAssertFalse(launcherShown)
    }

    /// #754: File > Open and a recent workspace chosen before the engine is connected, and a show
    /// double-clicked at launch, open once it is, with no error.
    func testOpenAndAShowFileAskedForBeforeTheEngineIsConnectedOpenOnceItIsReadyWithNoError() async throws {
        makePrefs(.launcher)
        let a = URL(fileURLWithPath: try runs.show("Demo", named: "A"))
        let b = URL(fileURLWithPath: try runs.show("Demo", named: "B"))
        let c = URL(fileURLWithPath: try runs.show("Demo", named: "C"))
        try await startApp(opening: [a]) {
            self.app.pickOpenURL = { b }
            Task { await self.app.openWorkspace() }
            Task { await self.app.openWorkspace(url: c) }
        }
        await assertEventually("all three open") { self.openNames() == ["A", "B", "C"] }
        XCTAssertEqual(alerts.errors, [], "no error alert")
    }

    func testNothingToRestoreShowsTheLauncher() async throws {
        makePrefs(.restore)
        try await startApp()
        XCTAssertTrue(app.allWindows.isEmpty)
        XCTAssertTrue(launcherShown)
    }

    func testNewBlankAndDoNothing() async throws {
        makePrefs(.newBlank)
        try await startApp()
        await assertEventually("one untitled workspace") { self.app.allWindows.count == 1 }
        XCTAssertNil(app.session.workspaces.first?.path)
        XCTAssertFalse(launcherShown)
        alerts.saveChoices = [.dontSave]
        try await quit()

        prefs.set(LaunchBehavior.nothing.rawValue, forKey: "launch-behavior")
        try await startApp()
        await settle()
        XCTAssertTrue(app.allWindows.isEmpty)
        XCTAssertFalse(launcherShown, "no window at all")
    }

    /// A quit while the engine is still answering the app (here the device lists the Preferences
    /// window asks for): the app closes its connection only once the engine has ended it, having
    /// read the `goodbye`. Closed under the answers, the connection was reset, which can throw away
    /// the goodbye before the engine reads it: the engine took the quit for a crash and played on.
    func testAQuitClosesTheAppConnectionOnlyAfterTheEngineReadTheGoodbye() async throws {
        makePrefs()
        try await startApp()
        for _ in 0..<20 {
            Task { _ = await self.app.session.appClient.send { .request(id: $0, .listDevices) } }
        }
        await Task.yield()
        try await quit()
        XCTAssertEqual(tap.appClosesAfterTheEngine, [true], "the engine ended the connection first")
    }

    func testThePreferenceIsReachableFromTheAppMenuAndKept() async throws {
        makePrefs()
        let appMenu = try XCTUnwrap(MainMenu.make().bar.items.first?.submenu)
        let item = try XCTUnwrap(appMenu.items.first { $0.action == #selector(AppDelegate.showPreferences(_:)) })
        XCTAssertEqual(item.keyEquivalent, "", "Command-comma stays Workspace Settings")
        try await startApp()
        let window = app.preferencesWindow
        delegate?.showPreferences(nil)
        XCTAssertEqual(window.window?.isVisible, true)
        XCTAssertEqual(window.launchPopup.titleOfSelectedItem, loc(LaunchBehavior.launcher.titleKey))
        window.launchPopup.selectItem(withTitle: loc(LaunchBehavior.newBlank.titleKey))
        _ = window.launchPopup.sendAction(window.launchPopup.action, to: window.launchPopup.target)
        alerts.saveChoices = [.dontSave]
        try await quit()
        try await startApp()
        await assertEventually("the new choice is obeyed") { self.app.allWindows.count == 1 }
        XCTAssertFalse(launcherShown)
        app.preferencesWindow.reload()
        XCTAssertEqual(
            app.preferencesWindow.launchPopup.titleOfSelectedItem, loc(LaunchBehavior.newBlank.titleKey))
    }

    /// Flow "Choose Preferences with or without a workspace open": one window with its sections; choosing
    /// it again brings that same window forward.
    func testPreferencesOpenWithOrWithoutAWorkspaceAndAgainBringsTheSameWindowForward() async throws {
        makePrefs()
        try await startApp()
        XCTAssertTrue(app.allWindows.isEmpty)
        delegate?.showPreferences(nil)
        let window = try XCTUnwrap(app.preferencesWindow.window)
        XCTAssertTrue(window.isVisible, "opens with no workspace open")
        XCTAssertEqual(
            app.preferencesWindow.tabs.tabViewItems.map(\.label), [loc("prefs.general"), loc("prefs.audio")])
        await app.openWorkspace(url: URL(fileURLWithPath: try runs.show("Demo", named: "A")))
        await assertEventually { self.openNames() == ["A"] }
        window.orderBack(nil)
        delegate?.showPreferences(nil)
        XCTAssertTrue(app.preferencesWindow.window === window, "the same window")
        XCTAssertEqual(NSApp.windows.filter { $0.identifier?.rawValue == AX.preferencesWindow }.count, 1)
        XCTAssertTrue(window.isVisible)
        XCTAssertTrue(window.isKeyWindow || NSApp.keyWindow == nil, "brought forward")
    }

    /// Flow "General: change At launch to each option, quit and relaunch": the app does what was chosen.
    func testEachLaunchChoiceMadeInTheWindowIsWhatTheNextLaunchDoes() async throws {
        makePrefs()
        try await startApp()
        func choose(_ behavior: LaunchBehavior) {
            delegate?.showPreferences(nil)
            let popup = app.preferencesWindow.launchPopup
            popup.selectItem(withTitle: loc(behavior.titleKey))
            _ = popup.sendAction(popup.action, to: popup.target)
        }
        choose(.restore)
        try await quit()
        try await startApp()
        XCTAssertTrue(app.allWindows.isEmpty)
        XCTAssertTrue(launcherShown, "reopen with nothing to reopen shows the launcher")
        choose(.newBlank)
        try await quit()
        try await startApp()
        await assertEventually("a new blank workspace") { self.app.allWindows.count == 1 }
        XCTAssertFalse(launcherShown)
        choose(.nothing)
        alerts.saveChoices = [.dontSave]  // each launch has its own alerts: the blank workspace is not kept
        try await quit()
        try await startApp()
        await settle()
        XCTAssertTrue(app.allWindows.isEmpty)
        XCTAssertFalse(launcherShown, "nothing at all")
        choose(.launcher)
        try await quit()
        try await startApp()
        XCTAssertTrue(launcherShown)
        XCTAssertTrue(app.allWindows.isEmpty)
    }
}

/// Which autosaves are offered (#332), on the scan data alone.
final class AutosaveOfferTests: XCTestCase {
    private let w = ModelID("00000000-0000-0000-0000-0000000000a1")
    private let other = ModelID("00000000-0000-0000-0000-0000000000b2")

    private func entry(_ id: ModelID, ms: Int64?, stale: Bool, hash: String? = "00000000000000aa")
        -> RecoveryEntryInfo
    {
        RecoveryEntryInfo(workspaceId: id, pathHash: hash, showName: nil, modifiedMs: ms, stale: stale)
    }

    private func holder(_ id: ModelID, _ hash: String? = "00000000000000aa") -> AutosaveOffer.Holder {
        AutosaveOffer.Holder(workspace: id, pathHash: hash)
    }

    func testACurrentAutosaveIsOfferedOnlyWhenNoWindowHoldsItsWorkspace() {
        let mine = entry(w, ms: 5, stale: false)
        let lost = entry(other, ms: 5, stale: false)
        let window = AutosaveOffer.Window(workspace: w, cover: AutosaveCover())
        XCTAssertEqual(AutosaveOffer.offerable([mine, lost], held: [holder(w)], windows: [window]), [lost])
    }

    /// #359: a copy of the open show (same workspace id, other path) left a current autosave; it
    /// is nobody's, so it is offered, and the open copy's own is not.
    func testAnotherCopysCurrentAutosaveIsOfferedWhileItsWorkspaceIsOpen() {
        let mine = entry(w, ms: 5, stale: false)
        let copy = entry(w, ms: 6, stale: false, hash: "00000000000000bb")
        let window = AutosaveOffer.Window(workspace: w, cover: AutosaveCover())
        XCTAssertEqual(AutosaveOffer.offerable([mine, copy], held: [holder(w)], windows: [window]), [copy])
    }

    /// Without a hash on either side (an untitled window, an engine that does not send it, an
    /// untitled workspace's autosave) the workspace id alone decides, as before.
    func testWithoutAHashOnEitherSideTheWorkspaceIdDecides() {
        let copy = entry(w, ms: 6, stale: false, hash: "00000000000000bb")
        let untitled = entry(w, ms: 7, stale: false, hash: nil)
        let window = AutosaveOffer.Window(workspace: w, cover: AutosaveCover())
        XCTAssertEqual(AutosaveOffer.offerable([copy, untitled], held: [holder(w, nil)], windows: [window]), [])
        XCTAssertEqual(AutosaveOffer.offerable([untitled], held: [holder(w)], windows: [window]), [])
        XCTAssertEqual(AutosaveOffer.offerable([untitled], held: [holder(other, nil)], windows: []), [untitled])
    }

    /// #385: a window known to be untitled (restored from a copy's autosave, it kept that
    /// workspace id) holds only its own hashless autosave, not the saved copies'.
    func testAnUntitledWindowHoldsOnlyTheHashlessAutosave() {
        let copy = entry(w, ms: 6, stale: false, hash: "00000000000000bb")
        let own = entry(w, ms: 7, stale: false, hash: nil)
        let held: Set = [AutosaveOffer.Holder(workspace: w, pathHash: nil, untitled: true)]
        let window = AutosaveOffer.Window(workspace: w, cover: AutosaveCover())
        XCTAssertEqual(AutosaveOffer.offerable([copy, own], held: held, windows: [window]), [copy])
    }

    /// Another copy's autosave restored into a window (which got a fresh workspace id) is that
    /// window's: not offered again.
    func testACurrentAutosaveLoadedIntoAWindowIsNotOfferedAgain() {
        let copy = entry(w, ms: 6, stale: false, hash: "00000000000000bb")
        var cover = AutosaveCover()
        cover.load(copy)
        let windows = [
            AutosaveOffer.Window(workspace: w, cover: AutosaveCover()),
            AutosaveOffer.Window(workspace: other, cover: cover),
        ]
        XCTAssertEqual(
            AutosaveOffer.offerable([copy], held: [holder(w), holder(other, nil)], windows: windows), [])
    }

    /// A restore by `open` covers the exact offer time of the window's own workspace only.
    func testASetAsideAutosaveOfAnOpenWorkspaceIsOfferedUnlessThatAutosaveWasRestored() {
        let stale = entry(w, ms: 1_000, stale: true)
        var cover = AutosaveCover()
        XCTAssertEqual(
            AutosaveOffer.offerable([stale], held: [holder(w)], windows: [.init(workspace: w, cover: cover)]), [stale],
            "opened from its file: the file's time says nothing reliable")
        cover.loadOwn(modifiedMs: 2_000)
        XCTAssertEqual(
            AutosaveOffer.offerable([stale], held: [holder(w)], windows: [.init(workspace: w, cover: cover)]), [stale],
            "a later autosave was restored: it need not contain this one")
        cover.loadOwn(modifiedMs: 1_000)
        XCTAssertEqual(
            AutosaveOffer.offerable([stale], held: [holder(w)], windows: [.init(workspace: w, cover: cover)]), [])
        XCTAssertEqual(
            AutosaveOffer.offerable([stale], held: [holder(w)], windows: [.init(workspace: other, cover: cover)]),
            [stale],
            "another workspace's window covers nothing of this one")
        XCTAssertEqual(
            AutosaveOffer.offerable(
                [entry(w, ms: nil, stale: true)], held: [holder(w)], windows: [.init(workspace: w, cover: cover)]),
            [entry(w, ms: nil, stale: true)], "no time: never matched")
    }

    /// `open_recovery` covers that entry exactly (workspace id, path hash, time), whatever the
    /// window's own workspace id.
    func testAWindowOpenedFromAnAutosaveCoversExactlyThatEntry() {
        var cover = AutosaveCover()
        cover.load(entry(w, ms: 1_000, stale: true))
        let windows = [AutosaveOffer.Window(workspace: other, cover: cover)]
        XCTAssertEqual(
            AutosaveOffer.offerable([entry(w, ms: 1_000, stale: true)], held: [holder(w)], windows: windows), [])
        for different in [
            entry(w, ms: 999, stale: true), entry(w, ms: 1_001, stale: true),
            entry(w, ms: 1_000, stale: true, hash: "00000000000000bb"),
        ] {
            XCTAssertEqual(AutosaveOffer.offerable([different], held: [holder(w)], windows: windows), [different])
        }
    }
}

final class SystemEngineProcessesTests: XCTestCase {
    @MainActor
    func testOnlyALiveOpenLabEngineIsAnEngine() {
        let p = SystemEngineProcesses(executable: nil, bundleID: "x", infoURL: URL(fileURLWithPath: "/nonexistent"))
        XCTAssertFalse(p.isEngine(0), "a process group, never a pid")
        XCTAssertFalse(p.isEngine(-1), "every process, never a pid")
        XCTAssertFalse(p.isEngine(1), "launchd")
        XCTAssertFalse(p.isEngine(getpid()), "a live process that is not the engine (pid reuse)")
        XCTAssertFalse(p.isEngine(Int32.max), "no such process")
        // Signalling something that is not an engine does nothing.
        p.signal(getpid(), .terminate)
    }

    /// A live process whose program is named `openlab-engine` (a copy of sleep) reads as an engine,
    /// and once it has exited it does not.
    @MainActor
    func testALiveProcessNamedOpenLabEngineIsAnEngine() throws {
        let sleep = try Data(contentsOf: URL(fileURLWithPath: "/bin/sleep"))
        let child = Process()
        child.executableURL = try Self.keptProgram(SystemEngineProcesses.engineName, sleep)
        child.arguments = ["30"]
        try child.run()
        defer { if child.isRunning { child.terminate() } }
        let p = SystemEngineProcesses(executable: nil, bundleID: "x", infoURL: URL(fileURLWithPath: "/nonexistent"))
        XCTAssertTrue(p.isEngine(child.processIdentifier))
        child.terminate()
        child.waitUntilExit()
        XCTAssertFalse(p.isEngine(child.processIdentifier), "gone once it exited")
    }

    /// A test program at a fixed path, made once and never removed (#484). The first exec of a
    /// new executable is held by the kernel until Gatekeeper (syspolicyd) has checked it, and
    /// checks run one at a time. A program deleted while it is checked has crashed syspolicyd
    /// (macOS 26.7: `SecStaticCode` reading a vanished Mach-O), and an exec queued behind that
    /// check was then never let run, so a child that should have exited at once hung the test
    /// run. A program kept at one path is checked once, and never vanishes under the check.
    private static func keptProgram(_ name: String, _ contents: Data) throws -> URL {
        let fm = FileManager.default
        let dir = fm.temporaryDirectory.appendingPathComponent("openLabTests-programs", isDirectory: true)
        try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent(name)
        if fm.isExecutableFile(atPath: url.path), fm.contents(atPath: url.path) == contents { return url }
        // Renamed into place: a copy another test run is executing keeps its own file.
        let temp = dir.appendingPathComponent(".\(name).\(UUID().uuidString)")
        try contents.write(to: temp)
        try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: temp.path)
        guard rename(temp.path, url.path) == 0 else {
            let code = POSIXErrorCode(rawValue: errno) ?? .EIO
            try? fm.removeItem(at: temp)
            throw POSIXError(code)
        }
        return url
    }

    /// Reaps the child `pid`, waiting at most `timeout` seconds. The blocking `waitpid` runs on its
    /// own thread so a child that never ends fails this test (with its process state) instead of
    /// hanging the whole test run; such a child is killed so the thread is freed. The status, or nil.
    @MainActor @discardableResult
    private func reap(
        _ pid: pid_t, timeout: TimeInterval = 10, _ what: String = "", file: StaticString = #filePath,
        line: UInt = #line
    ) -> Int32? {
        final class Box: @unchecked Sendable {
            var result: pid_t = 0
            var status: Int32 = 0
            var error: Int32 = 0
        }
        guard pid > 0 else {  // 0 or -1 would wait for, and kill, a whole process group
            XCTFail("no child to reap (pid \(pid)) \(what)", file: file, line: line)
            return nil
        }
        let box = Box()
        // A semaphore, not an expectation: it is waited on twice (before and after the kill).
        let reaped = DispatchSemaphore(value: 0)
        Thread.detachNewThread {
            var status: Int32 = 0
            var r: pid_t
            repeat { r = waitpid(pid, &status, 0) } while r < 0 && errno == EINTR
            box.result = r
            box.status = status
            box.error = r < 0 ? errno : 0
            reaped.signal()
        }
        if reaped.wait(timeout: .now() + timeout) == .timedOut {
            let state = Self.processState(pid)
            kill(pid, SIGKILL)
            let after = reaped.wait(timeout: .now() + 10) == .timedOut ? "; not reaped 10 s after SIGKILL" : ""
            XCTFail(
                "child \(pid) \(what) did not exit within \(timeout) s; it was \(state)\(after)", file: file, line: line
            )
            return nil
        }
        guard box.result == pid else {
            XCTFail("waitpid(\(pid)) \(what) returned \(box.result), errno \(box.error)", file: file, line: line)
            return nil
        }
        return box.status
    }

    /// What the kernel says `pid` is doing: its status (run, sleep, stop, zombie), flags and program.
    @MainActor
    private static func processState(_ pid: pid_t) -> String {
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size else { return "gone (errno \(errno))" }
        let name = SystemEngineProcesses.executableName(of: pid) ?? "?"
        return "status \(info.pbi_status) flags 0x\(String(info.pbi_flags, radix: 16)) pgid \(info.pbi_pgid) "
            + "ppid \(info.pbi_ppid) program \(name)"
    }

    private func scratchDirectory() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        return dir
    }

    /// What a starting engine prints on stderr reaches the app (#263): the spawned program's
    /// stderr is the log file, and the tail reads exactly what was written since the spawn.
    @MainActor
    func testWhatTheEnginePrintsOnStderrIsReadBack() throws {
        let dir = try scratchDirectory()
        let program = try Self.keptProgram(
            "stderr-lines.sh",
            Data("#!/bin/sh\necho 'no audio device'\necho 'second line' >&2\necho 'no audio device' >&2\n".utf8))
        let log = dir.appendingPathComponent("logs/engine-stderr.log")
        let p = SystemEngineProcesses(
            executable: program, bundleID: "x", infoURL: dir.appendingPathComponent("engine.json"), stderrURL: log,
            watchStderr: false)
        XCTAssertEqual(reap(try p.spawnEngine()), 0, "it ran and exited 0")
        XCTAssertEqual(p.stderrTail.read(), ["second line", "no audio device"], "stdout is not read")
        XCTAssertEqual(p.stderrTail.read(), [], "each line once")
    }

    /// #376: an app relaunched after a crash attaches to the engine still running; what that engine
    /// prints on stderr afterwards (not what it printed before) reaches the app's log.
    @MainActor
    func testTheStderrOfAnEngineAlreadyRunningIsReadBack() async throws {
        final class Lines: @unchecked Sendable {
            private let lock = NSLock()
            private var all: [String] = []
            func add(_ line: String) {
                lock.lock()
                all.append(line)
                lock.unlock()
            }
            var value: [String] {
                lock.lock()
                defer { lock.unlock() }
                return all
            }
        }
        let engine = try await TestEngine.start()
        defer { engine.stop() }
        let log = engine.support.appendingPathComponent("engine-stderr.log")
        let handle = try FileHandle(forWritingTo: log)
        try handle.seekToEnd()
        try handle.write(contentsOf: Data("said before the app came\n".utf8))
        // Over the size the app empties between runs: a running engine's file is not replaced.
        try handle.write(contentsOf: Data(count: Int(EngineStderrTail.fileLimit) + 1))
        try handle.write(contentsOf: Data("\n".utf8))
        let inode = try FileManager.default.attributesOfItem(atPath: log.path)[.systemFileNumber] as? Int
        let lines = Lines()
        let p = SystemEngineProcesses(infoURL: engine.infoURL, stderrURL: log, stderrSink: { lines.add($0) })
        try handle.write(contentsOf: Data("thread panicked at engine\n".utf8))
        try handle.close()
        XCTAssertEqual(try FileManager.default.attributesOfItem(atPath: log.path)[.systemFileNumber] as? Int, inode)
        await assertEventually("the attached engine's later output is logged") {
            lines.value == ["thread panicked at engine"]
        }
        withExtendedLifetime(p) {}
    }

    /// A stderr log the app cannot open (read-only, a directory) costs the engine its log, never
    /// its start: the engine is spawned with /dev/null instead. The program is `true` (a system
    /// program, which Gatekeeper never holds: see `keptProgram`), so it runs and exits 0.
    @MainActor
    func testAnUnusableStderrLogDoesNotStopTheEngineStarting() throws {
        let dir = try scratchDirectory()
        let program = URL(fileURLWithPath: "/usr/bin/true")
        let readOnly = dir.appendingPathComponent("readonly.log")
        try Data("old\n".utf8).write(to: readOnly)
        try FileManager.default.setAttributes([.posixPermissions: 0o400], ofItemAtPath: readOnly.path)
        let folder = dir.appendingPathComponent("folder.log")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        for log in [readOnly, folder] {
            let p = SystemEngineProcesses(
                executable: program, bundleID: "x", infoURL: dir.appendingPathComponent("engine.json"),
                stderrURL: log, watchStderr: false)
            XCTAssertEqual(reap(try p.spawnEngine(), log.lastPathComponent), 0, log.lastPathComponent)
        }
    }

    /// A child that never exits fails the wait within its bound, saying what the child was
    /// doing, and is killed and reaped, instead of hanging every later test (#484: a blocking
    /// `waitpid` held the whole mac test run for an hour).
    @MainActor
    func testAChildThatNeverExitsFailsTheWaitInsteadOfHangingTheRun() throws {
        var pid: pid_t = 0
        let argv: [UnsafeMutablePointer<CChar>?] = [strdup("/bin/sleep"), strdup("600"), nil]
        defer { for a in argv { free(a) } }
        XCTAssertEqual(posix_spawn(&pid, "/bin/sleep", nil, nil, argv, nil), 0)
        let options = XCTExpectedFailure.Options()
        // Only the bound's own failure, and only once the killed child was reaped.
        options.issueMatcher = {
            $0.compactDescription.contains("did not exit within") && !$0.compactDescription.contains("not reaped")
        }
        XCTExpectFailure("the child is still sleeping when the wait ends", options: options) {
            XCTAssertNil(reap(pid, timeout: 0.5))
        }
        let alive = kill(pid, 0)
        let error = errno
        XCTAssertEqual(alive, -1, "killed and reaped: no such process")
        XCTAssertEqual(error, ESRCH)
    }

    private final class Lines: @unchecked Sendable {
        private let lock = NSLock()
        private var all: [String] = []
        func add(_ line: String) {
            lock.lock()
            all.append(line)
            lock.unlock()
        }
        var value: [String] {
            lock.lock()
            defer { lock.unlock() }
            return all
        }
    }

    /// The watcher logs lines appended to the file, a respawn's watcher replaces the old one, and
    /// the old one closes its descriptor and says nothing more.
    func testTheStderrWatcherLogsAppendedLinesAndIsReplacedOnRespawn() throws {
        let dir = try scratchDirectory()
        let url = dir.appendingPathComponent("e.log")
        let tail = EngineStderrTail(url: url)
        XCTAssertTrue(tail.prepare())
        let handle = try FileHandle(forWritingTo: url)
        defer { try? handle.close() }

        let first = Lines()
        let seen = expectation(description: "first line")
        let w1 = EngineStderrWatcher(tail: tail) { line in
            first.add(line)
            seen.fulfill()
        }
        let closed = expectation(description: "first watcher's descriptor closed")
        w1.onClosed = { closed.fulfill() }
        w1.start()
        handle.seekToEndOfFile()
        handle.write(Data("boom\n".utf8))
        wait(for: [seen], timeout: 10)
        XCTAssertEqual(first.value, ["boom"])

        let second = Lines()
        let seen2 = expectation(description: "second watcher's line")
        let w2 = EngineStderrWatcher(tail: tail) { line in
            second.add(line)
            seen2.fulfill()
        }
        w1.stop()
        wait(for: [closed], timeout: 10)
        w2.start()
        handle.write(Data("again\n".utf8))
        wait(for: [seen2], timeout: 10)
        w2.stop()
        XCTAssertEqual(second.value, ["again"])
        XCTAssertEqual(first.value, ["boom"], "a stopped watcher logs nothing")
    }

    func testTheStderrTailIsBounded() throws {
        let dir = try scratchDirectory()
        let url = dir.appendingPathComponent("e.log")
        let tail = EngineStderrTail(url: url)
        XCTAssertTrue(tail.prepare())
        let handle = try FileHandle(forWritingTo: url)
        func write(_ text: String) {
            handle.seekToEndOfFile()
            handle.write(Data(text.utf8))
        }

        write("par")
        XCTAssertEqual(tail.read(), [], "a line is complete at its newline")
        write("tial\n" + String(repeating: "x", count: 5000) + "\n")
        let lines = tail.read()
        XCTAssertEqual(lines.first, "partial")
        XCTAssertEqual(lines.last?.count, EngineStderrTail.lineLimit + 3, "a long line is cut")

        // A flood larger than one read keeps the newest part; a budget caps the lines returned.
        write(String(repeating: "noise\n", count: 100_000))
        let flood = tail.read()
        XCTAssertLessThanOrEqual(flood.count, EngineStderrTail.lineBudget + 1)
        XCTAssertEqual(flood.last, "(further engine stderr output is not logged)")
        write("more\n")
        XCTAssertEqual(tail.read(), [], "nothing is logged past the budget")

        // The file emptied under the reader (a new run's prepare) restarts it at the top.
        handle.truncateFile(atOffset: 0)
        let fresh = EngineStderrTail(url: url)
        XCTAssertTrue(fresh.prepare())
        write("again\n")
        XCTAssertEqual(fresh.read(), ["again"])
        try handle.close()
        // Over the limit at the start of a run: emptied, so the file cannot grow without end.
        try Data(count: Int(EngineStderrTail.fileLimit) + 1).write(to: url)
        XCTAssertTrue(fresh.prepare())
        XCTAssertEqual((try FileManager.default.attributesOfItem(atPath: url.path)[.size] as? NSNumber)?.intValue, 0)
    }

    @MainActor
    func testAMissingProgramIsAnErrorNotACrash() {
        let missing = URL(fileURLWithPath: "/nonexistent/openlab-engine")
        let p = SystemEngineProcesses(executable: missing, bundleID: "x", infoURL: URL(fileURLWithPath: "/nonexistent"))
        XCTAssertThrowsError(try p.spawnEngine()) { error in
            XCTAssertEqual(error as? EngineSpawnError, .missingExecutable(missing.path))
        }
        guard case .failure(.missing) = p.readInfo() else { return XCTFail() }
    }
}

final class SingleInstanceTests: XCTestCase {
    /// A second copy hands over to the one already running; two started at once agree on one.
    func testOnlyTheFirstLaunchedCopyStays() {
        let early = SingleInstance.Instance(pid: 900, launched: Date(timeIntervalSince1970: 100))
        let late = SingleInstance.Instance(pid: 300, launched: Date(timeIntervalSince1970: 200))
        XCTAssertEqual(SingleInstance.handOver(me: late, others: [early, late]), early)
        XCTAssertNil(SingleInstance.handOver(me: early, others: [early, late]))
        XCTAssertNil(SingleInstance.handOver(me: early, others: [early]), "alone: it runs")
        // Same or unknown launch date: the lower pid stays, as both copies see it.
        let a = SingleInstance.Instance(pid: 10, launched: nil)
        let b = SingleInstance.Instance(pid: 20, launched: Date(timeIntervalSince1970: 1))
        XCTAssertEqual(SingleInstance.handOver(me: b, others: [a, b]), a)
        XCTAssertNil(SingleInstance.handOver(me: a, others: [a, b]))
    }
}

/// The launch path of a second copy, with the system pieces injected (#338, #336).
@MainActor
final class AppLaunchTests: XCTestCase {
    private var log: [String] = []

    private final class FirstCopy: RunningCopy {
        let processIdentifier: pid_t = 4242
        let record: (String) -> Void
        init(record: @escaping (String) -> Void) { self.record = record }
        func activate(options: NSApplication.ActivationOptions) -> Bool {
            record(options.contains(.activateIgnoringOtherApps) ? "activate(ignoringOtherApps)" : "activate")
            return true
        }
        @available(macOS 14, *)
        func activate(from application: NSRunningApplication, options: NSApplication.ActivationOptions) -> Bool {
            record(application == NSRunningApplication.current ? "activate(fromThisCopy)" : "activate(fromOther)")
            return true
        }
    }

    private func launch(first: RunningCopy?, cooperative: Bool) -> AppLaunch {
        AppLaunch(
            runningFirst: { first },
            makeEngine: { [unowned self] in
                log.append("engine")
                // No engine: nothing is listening and nothing is spawned (only what is built counts).
                let processes = ScriptedProcesses()
                let session = EngineSession(
                    transport: WebSocketTransport(), infoProvider: { .failure(.missing) },
                    scheduler: ManualScheduler())
                return (session, EngineSupervisor(processes: processes, session: session))
            },
            installMenu: { [unowned self] _ in log.append("menu") },
            activation: HandOverActivation(cooperative: cooperative) { [unowned self] copy in
                log.append("yield(\(copy.processIdentifier))")
            },
            terminate: { [unowned self] in log.append("terminate") })
    }

    private func runLaunch(_ delegate: AppDelegate) {
        delegate.applicationWillFinishLaunching(Notification(name: NSApplication.willFinishLaunchingNotification))
        delegate.applicationDidFinishLaunching(Notification(name: NSApplication.didFinishLaunchingNotification))
    }

    /// The second copy builds no menu and no engine session, fronts the first and exits; the
    /// delegate hooks that come after never reach the session either.
    func testASecondCopyHandsOverWithoutTouchingTheEngine() {
        let delegate = AppDelegate(
            launch: launch(first: FirstCopy { [unowned self] in log.append($0) }, cooperative: true))
        delegate.applicationWillFinishLaunching(Notification(name: NSApplication.willFinishLaunchingNotification))
        XCTAssertTrue(delegate.isSecondInstance)
        XCTAssertEqual(log, [], "nothing until it is the active app")
        delegate.applicationDidFinishLaunching(Notification(name: NSApplication.didFinishLaunchingNotification))
        XCTAssertEqual(log, ["yield(4242)", "activate(fromThisCopy)", "terminate"])
        XCTAssertFalse(delegate.applicationShouldHandleReopen(NSApp, hasVisibleWindows: false))
        XCTAssertEqual(delegate.applicationShouldTerminate(NSApp), .terminateNow)
        XCTAssertEqual(log, ["yield(4242)", "activate(fromThisCopy)", "terminate"], "no menu, no engine, no session")
    }

    /// macOS 14+ activation is cooperative: the exiting copy yields, then asks for the first's
    /// activation from itself (`activate(from:options:)`, as NSRunningApplication.h says). Before
    /// 14 the first is activated over every other app.
    func testTheHandOverActivationFitsTheSystem() {
        let first = FirstCopy { [unowned self] in log.append($0) }
        runLaunch(AppDelegate(launch: launch(first: first, cooperative: true)))
        XCTAssertEqual(log, ["yield(4242)", "activate(fromThisCopy)", "terminate"])
        log = []
        runLaunch(AppDelegate(launch: launch(first: first, cooperative: false)))
        XCTAssertEqual(log, ["activate(ignoringOtherApps)", "terminate"])
        if #available(macOS 14, *) {
            XCTAssertTrue(HandOverActivation.live.cooperative)
        } else {
            XCTAssertFalse(HandOverActivation.live.cooperative)
        }
    }

    func testTheFirstCopyBuildsItsMenuAndTheTestHostIsNeverASecondCopy() {
        let delegate = AppDelegate(launch: launch(first: nil, cooperative: true))
        delegate.applicationWillFinishLaunching(Notification(name: NSApplication.willFinishLaunchingNotification))
        XCTAssertFalse(delegate.isSecondInstance)
        XCTAssertEqual(log, ["menu"])
        XCTAssertNil(AppLaunch.live.runningFirst(), "the unit-test host shares no engine with anyone")
    }
}

/// #368: a click anywhere on the engine alarm must leave the workspace window key, so GO and the
/// transport keys keep working while the engine is down. #800: it is a standard alert window.
@MainActor
final class EngineAlarmPanelTests: XCTestCase {
    func testNothingInTheAlarmMakesItKey() throws {
        let alarm = EngineAlarmPanel()
        alarm.show(title: "Engine stopped", message: "The engine stopped.")
        alarm.setDetail("detail")
        alarm.setRestoreAction {}
        defer { alarm.dismiss() }
        let panel = try XCTUnwrap(alarm.panel as? NSPanel)
        XCTAssertTrue(panel.becomesKeyOnlyIfNeeded)
        XCTAssertEqual(panel.level, .floating)
        XCTAssertFalse(panel.isKeyWindow)
        func walk(_ v: NSView) -> [NSView] { [v] + v.subviews.flatMap(walk) }
        let views = walk(try XCTUnwrap(panel.contentView))
        XCTAssertTrue(views.contains { ($0 as? NSTextField)?.stringValue == "The engine stopped." })
        for v in views { XCTAssertFalse(v.needsPanelToBecomeKey, "\(type(of: v))") }
    }

    /// Flow: the engine stops → a standard critical alert with the app icon, the bold message, the
    /// explanation and its detail, and Restore Autosaves / Dismiss buttons that work without a modal.
    func testTheAlarmIsAStandardCriticalAlertWhoseButtonsStillWork() throws {
        let alarm = EngineAlarmPanel()
        var restored = 0
        alarm.show(title: "The engine crashed", message: "Cues stopped.")
        alarm.setDetail("2 autosaves")
        alarm.setRestoreAction { restored += 1 }
        defer { alarm.dismiss() }
        XCTAssertEqual(alarm.alertStyle, .critical)
        let panel = try XCTUnwrap(alarm.panel)
        XCTAssertEqual(panel.identifier?.rawValue, AX.engineAlarm)
        let said = sheetText(panel)
        for part in ["The engine crashed", "Cues stopped.", "2 autosaves"] {
            XCTAssertTrue(said.contains(part), said)
        }
        XCTAssertTrue(alarm.isVisible)
        XCTAssertTrue(pressButton(loc("engine.alarm.restore"), in: panel))
        XCTAssertEqual(restored, 1)
        XCTAssertTrue(alarm.isVisible, "Restore leaves the alarm up")
        XCTAssertFalse(pressButton(loc("engine.alarm.restore"), in: try XCTUnwrap(alarm.panel)), "the offer is spent")
        XCTAssertTrue(pressButton(loc("engine.alarm.dismiss"), in: try XCTUnwrap(alarm.panel)))
        XCTAssertFalse(alarm.isVisible)
    }

    /// Flow: Dismiss, then the engine's later news (a detail line, a spent offer) never brings the
    /// alert back unasked; a new offer does.
    func testADismissedAlertStaysHiddenWhenItsDetailOrOfferChanges() {
        let alarm = EngineAlarmPanel()
        defer { alarm.dismiss() }
        alarm.show(title: "The engine crashed", message: "Cues stopped.")
        alarm.setRestoreAction {}
        XCTAssertTrue(pressButton(loc("engine.alarm.dismiss"), in: alarm.panel ?? NSWindow()))
        XCTAssertFalse(alarm.isVisible)
        alarm.setDetail("1 autosave")
        alarm.setRestoreAction(nil)
        XCTAssertFalse(alarm.isVisible, "setDetail and clearing the offer leave it hidden")

        alarm.show(title: "Recover", message: "Work was autosaved.", kind: .recoveryOffer)
        alarm.setRestoreAction {}
        XCTAssertTrue(pressButton(loc("engine.alarm.notNow"), in: alarm.panel ?? NSWindow()))
        alarm.setDetail("2 autosaves")
        alarm.setRestoreAction(nil)
        XCTAssertFalse(alarm.isVisible, "Not Now stays hidden")
        alarm.setRestoreAction {}
        XCTAssertTrue(alarm.isVisible, "a new offer shows it")
    }

    /// Flow: autosaved work after an unclean end → an ordinary alert with Restore Autosaves / Not Now.
    func testTheRecoveryOfferIsAnOrdinaryAlertWithNotNow() throws {
        let alarm = EngineAlarmPanel()
        alarm.show(title: "Recover", message: "Work was autosaved.", kind: .recoveryOffer)
        alarm.setRestoreAction {}
        defer { alarm.dismiss() }
        XCTAssertEqual(alarm.alertStyle, .warning)
        let panel = try XCTUnwrap(alarm.panel)
        XCTAssertTrue(pressButton(loc("engine.alarm.notNow"), in: panel))
        XCTAssertFalse(alarm.isVisible)
    }
}
